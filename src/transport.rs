use anyhow::{anyhow, Context, Result};
use std::io;
use std::time::Duration;

pub trait Io {
    fn send_all(&mut self, data: &[u8]) -> Result<()>;
    fn recv_some(&mut self, buf: &mut [u8]) -> Result<usize>;
    fn set_read_timeout(&mut self, timeout: Duration) -> Result<()>;
}

pub enum Stream {
    Serial(SerialStream),
    #[cfg(target_os = "linux")]
    Rfcomm(RfcommStream),
}

impl Io for Stream {
    fn send_all(&mut self, data: &[u8]) -> Result<()> {
        match self {
            Stream::Serial(s) => s.send_all(data),
            #[cfg(target_os = "linux")]
            Stream::Rfcomm(s) => s.send_all(data),
        }
    }

    fn recv_some(&mut self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Stream::Serial(s) => s.recv_some(buf),
            #[cfg(target_os = "linux")]
            Stream::Rfcomm(s) => s.recv_some(buf),
        }
    }

    fn set_read_timeout(&mut self, timeout: Duration) -> Result<()> {
        match self {
            Stream::Serial(s) => s.set_read_timeout(timeout),
            #[cfg(target_os = "linux")]
            Stream::Rfcomm(s) => s.set_read_timeout(timeout),
        }
    }
}

pub fn connect_serial(path: &str, timeout: Duration) -> Result<Stream> {
    Ok(Stream::Serial(SerialStream::open(path, timeout)?))
}

#[cfg(target_os = "linux")]
pub fn connect_rfcomm(mac: &str, channel: u8, timeout: Duration) -> Result<Stream> {
    Ok(Stream::Rfcomm(RfcommStream::connect(
        mac, channel, timeout,
    )?))
}

#[cfg(not(target_os = "linux"))]
pub fn connect_rfcomm(_mac: &str, _channel: u8, _timeout: Duration) -> Result<Stream> {
    Err(anyhow!(
        "RFCOMM MAC connection is only supported on Linux; on macOS use --name or --device (/dev/cu.*)"
    ))
}

// ---------- Serial (macOS / Linux tty) ----------

use std::os::fd::RawFd;

pub struct SerialStream {
    fd: RawFd,
}

impl SerialStream {
    pub fn open(path: &str, timeout: Duration) -> Result<Self> {
        use std::ffi::CString;
        let cpath = CString::new(path).with_context(|| format!("invalid device path: {path}"))?;
        let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
        if fd < 0 {
            return Err(anyhow!(
                "open {} failed: {}",
                path,
                io::Error::last_os_error()
            ));
        }
        if let Err(e) = configure_tty(fd, timeout) {
            unsafe { libc::close(fd) };
            return Err(e.context(format!("failed to configure serial device {path}")));
        }
        Ok(Self { fd })
    }

    pub fn send_all(&mut self, data: &[u8]) -> Result<()> {
        let mut off = 0;
        while off < data.len() {
            let n = unsafe {
                libc::write(
                    self.fd,
                    data[off..].as_ptr() as *const libc::c_void,
                    data.len() - off,
                )
            };
            if n < 0 {
                return Err(anyhow!("write failed: {}", io::Error::last_os_error()));
            }
            off += n as usize;
        }
        Ok(())
    }

    pub fn recv_some(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock || err.kind() == io::ErrorKind::TimedOut {
                return Ok(0);
            }
            return Err(anyhow!("read failed: {}", err));
        }
        Ok(n as usize)
    }

    pub fn set_read_timeout(&mut self, timeout: Duration) -> Result<()> {
        let ds = (timeout.as_millis() / 100).clamp(1, 255) as u8;
        unsafe {
            let mut tio: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(self.fd, &mut tio) != 0 {
                return Err(anyhow!("tcgetattr failed: {}", io::Error::last_os_error()));
            }
            tio.c_cc[libc::VMIN] = 0;
            tio.c_cc[libc::VTIME] = ds;
            if libc::tcsetattr(self.fd, libc::TCSANOW, &tio) != 0 {
                return Err(anyhow!("tcsetattr failed: {}", io::Error::last_os_error()));
            }
        }
        Ok(())
    }
}

impl Drop for SerialStream {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

fn configure_tty(fd: RawFd, timeout: Duration) -> Result<()> {
    unsafe {
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut tio) != 0 {
            return Err(anyhow!("tcgetattr failed: {}", io::Error::last_os_error()));
        }
        // raw mode
        libc::cfmakeraw(&mut tio);
        // 115200 is a common default for BT serial; the Divoom protocol is baud-agnostic over RFCOMM
        // but setting a sane speed helps some drivers.
        let speed: libc::speed_t = libc::B115200;
        libc::cfsetispeed(&mut tio, speed);
        libc::cfsetospeed(&mut tio, speed);
        tio.c_cflag |= libc::CLOCAL | libc::CREAD;
        // read timeout: VMIN=0, VTIME in deciseconds
        let ds = (timeout.as_millis() / 100).clamp(1, 255) as u8;
        tio.c_cc[libc::VMIN] = 0;
        tio.c_cc[libc::VTIME] = ds;
        if libc::tcsetattr(fd, libc::TCSANOW, &tio) != 0 {
            return Err(anyhow!("tcsetattr failed: {}", io::Error::last_os_error()));
        }
        libc::tcflush(fd, libc::TCIOFLUSH);
    }
    Ok(())
}

// ---------- Linux RFCOMM ----------

#[cfg(target_os = "linux")]
pub struct RfcommStream {
    fd: RawFd,
}

#[cfg(target_os = "linux")]
impl RfcommStream {
    pub fn connect(mac: &str, channel: u8, timeout: Duration) -> Result<Self> {
        // Timebox Evo's SPP link is unreliable on a fresh connection: the first attempt
        // often fails (or drops while displaying the Bluetooth logo), and a retry succeeds.
        const ATTEMPTS: usize = 3;
        const RETRY_DELAY: Duration = Duration::from_millis(150);
        const SETTLE_DELAY: Duration = Duration::from_millis(400);

        let mut last = None;
        for _ in 0..ATTEMPTS {
            match try_connect(mac, channel, timeout) {
                Ok(fd) => {
                    // Give the firmware time to settle the RFCOMM channel before sending.
                    std::thread::sleep(SETTLE_DELAY);
                    return Ok(Self { fd });
                }
                Err(err) => {
                    last = Some(err);
                    std::thread::sleep(RETRY_DELAY);
                }
            }
        }
        Err(anyhow!(
            "connect to {} channel {} failed: {} (is the device paired and on?)",
            mac,
            channel,
            last.unwrap_or_else(|| io::Error::other("no connection attempt made"))
        ))
    }

    pub fn send_all(&mut self, data: &[u8]) -> Result<()> {
        let mut off = 0;
        while off < data.len() {
            let n = unsafe {
                libc::send(
                    self.fd,
                    data[off..].as_ptr() as *const libc::c_void,
                    data.len() - off,
                    0,
                )
            };
            if n < 0 {
                return Err(anyhow!("send failed: {}", io::Error::last_os_error()));
            }
            off += n as usize;
        }
        Ok(())
    }

    pub fn recv_some(&mut self, buf: &mut [u8]) -> Result<usize> {
        let n = unsafe { libc::recv(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len(), 0) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock || err.kind() == io::ErrorKind::TimedOut {
                return Ok(0);
            }
            return Err(anyhow!("recv failed: {}", err));
        }
        Ok(n as usize)
    }

    pub fn set_read_timeout(&mut self, timeout: Duration) -> Result<()> {
        set_rcv_timeout(self.fd, timeout)
    }
}

#[cfg(target_os = "linux")]
fn set_rcv_timeout(fd: RawFd, timeout: Duration) -> Result<()> {
    let tv = libc::timeval {
        tv_sec: timeout.as_secs() as libc::time_t,
        tv_usec: timeout.subsec_micros() as libc::suseconds_t,
    };
    let ret = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &tv as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    };
    if ret < 0 {
        return Err(anyhow!(
            "setsockopt(SO_RCVTIMEO) failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn try_connect(mac: &str, channel: u8, timeout: Duration) -> io::Result<RawFd> {
    const AF_BLUETOOTH: libc::c_int = 31;
    const BTPROTO_RFCOMM: libc::c_int = 3;
    const SOCK_STREAM: libc::c_int = 1;
    #[repr(C)]
    struct SockaddrRc {
        rc_family: libc::sa_family_t,
        rc_bdaddr: [u8; 6],
        rc_channel: u8,
    }

    let addr = parse_mac(mac).map_err(io::Error::other)?;
    let fd = unsafe { libc::socket(AF_BLUETOOTH, SOCK_STREAM, BTPROTO_RFCOMM) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }

    let tv = libc::timeval {
        tv_sec: timeout.as_secs() as libc::time_t,
        tv_usec: timeout.subsec_micros() as libc::suseconds_t,
    };
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_SNDTIMEO,
            &tv as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    if let Err(err) = set_rcv_timeout(fd, timeout) {
        unsafe { libc::close(fd) };
        return Err(io::Error::other(err));
    }

    let sa = SockaddrRc {
        rc_family: AF_BLUETOOTH as libc::sa_family_t,
        rc_bdaddr: addr,
        rc_channel: channel,
    };
    let ret = unsafe {
        libc::connect(
            fd,
            &sa as *const _ as *const libc::sockaddr,
            std::mem::size_of::<SockaddrRc>() as libc::socklen_t,
        )
    };
    if ret < 0 {
        let err = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(err);
    }
    Ok(fd)
}

#[cfg(target_os = "linux")]
impl Drop for RfcommStream {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

#[cfg(target_os = "linux")]
fn parse_mac(mac: &str) -> Result<[u8; 6]> {
    let parts: Vec<&str> = mac.trim().split(':').collect();
    if parts.len() != 6 {
        return Err(anyhow!(
            "invalid MAC address '{}': expected XX:XX:XX:XX:XX:XX",
            mac
        ));
    }
    let mut bytes = [0u8; 6];
    // bdaddr_t is little-endian in the kernel (reversed)
    for (i, p) in parts.iter().enumerate() {
        let v = u8::from_str_radix(p, 16)
            .with_context(|| format!("invalid MAC octet '{}' in '{}'", p, mac))?;
        bytes[5 - i] = v;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[test]
    fn parse_mac_reversed() {
        let b = super::parse_mac("11:22:33:44:55:66").unwrap();
        assert_eq!(b, [0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
    }
}
