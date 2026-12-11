//! Talking to the printer: discovery through bluetoothctl, an RFCOMM socket
//! and the print job itself.

use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::thread;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

use crate::protocol::{self, Status, LINE_BYTES, STATUS_LEN};

const RFCOMM_CHANNEL: u8 = 1;
const BTPROTO_RFCOMM: libc::c_int = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BdAddr([u8; 6]);

impl FromStr for BdAddr {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let parts: Vec<&str> = s.trim().split(':').collect();
        if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
            bail!("not a Bluetooth MAC address: {s}");
        }
        let mut addr = [0u8; 6];
        for (byte, part) in addr.iter_mut().zip(&parts) {
            *byte = u8::from_str_radix(part, 16)
                .map_err(|_| anyhow!("not a Bluetooth MAC address: {s}"))?;
        }
        Ok(Self(addr))
    }
}

impl fmt::Display for BdAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}

#[repr(C)]
struct SockaddrRc {
    family: libc::sa_family_t,
    bdaddr: [u8; 6],
    channel: u8,
}

/// An RFCOMM connection to the printer.
pub struct Connection {
    socket: File,
}

impl Connection {
    pub fn open(addr: BdAddr) -> Result<Self> {
        // SAFETY: plain socket(2); the descriptor is owned right away.
        let fd = unsafe {
            libc::socket(
                libc::AF_BLUETOOTH,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                BTPROTO_RFCOMM,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("cannot create an RFCOMM socket");
        }
        // SAFETY: fd is a fresh, valid descriptor that nothing else owns.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };

        let mut bdaddr = addr.0;
        bdaddr.reverse(); // BlueZ wants the address little-endian
        let sockaddr = SockaddrRc {
            family: libc::AF_BLUETOOTH as libc::sa_family_t,
            bdaddr,
            channel: RFCOMM_CHANNEL,
        };
        // SAFETY: sockaddr is a valid sockaddr_rc for the given length.
        let rc = unsafe {
            libc::connect(
                fd,
                std::ptr::addr_of!(sockaddr).cast(),
                std::mem::size_of::<SockaddrRc>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let hint = match err.raw_os_error() {
                Some(
                    libc::EHOSTDOWN | libc::EHOSTUNREACH | libc::ETIMEDOUT | libc::ECONNREFUSED,
                ) => ": the printer is off, asleep or connected to another device",
                _ => "",
            };
            return Err(anyhow!("cannot connect to {addr}: {err}{hint}"));
        }

        let socket = File::from(owned);
        set_timeout(&socket, libc::SO_RCVTIMEO, Duration::from_secs(60))?;
        set_timeout(&socket, libc::SO_SNDTIMEO, Duration::from_secs(30))?;
        Ok(Self { socket })
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.socket
            .write_all(data)
            .context("sending to the printer failed")
    }

    fn read_status(&mut self) -> Result<Status> {
        let mut buf = [0u8; STATUS_LEN];
        self.socket
            .read_exact(&mut buf)
            .context("no status reply from the printer")?;
        Status::parse(&buf)
    }

    fn reset(&mut self) -> Result<()> {
        self.send(&protocol::invalidate())?;
        self.send(&protocol::reset())?;
        self.send(&protocol::use_raster_mode())
    }

    pub fn status(&mut self) -> Result<Status> {
        self.reset()?;
        self.send(&protocol::get_status())?;
        self.read_status()
    }
}

fn set_timeout(socket: &File, option: libc::c_int, timeout: Duration) -> Result<()> {
    use std::os::fd::AsRawFd;
    let tv = libc::timeval {
        tv_sec: timeout.as_secs() as libc::time_t,
        tv_usec: 0,
    };
    // SAFETY: tv is a valid timeval for the given length.
    let rc = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            std::ptr::addr_of!(tv).cast(),
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()).context("cannot set a socket timeout");
    }
    Ok(())
}

/// What a print job reports while it runs.
pub enum Event {
    Message(String),
    Status(Status),
    /// Raster lines sent so far, of the total.
    Progress(usize, usize),
}

/// Print `lines` once. Refuses when the printer is not ready.
pub fn print_job(
    conn: &mut Connection,
    lines: &[[u8; LINE_BYTES]],
    events: &mut dyn FnMut(Event),
) -> Result<Status> {
    let result = run_job(conn, lines, events);
    // Leave the printer in a clean state whatever happened.
    let _ = conn.reset();
    result
}

fn run_job(
    conn: &mut Connection,
    lines: &[[u8; LINE_BYTES]],
    events: &mut dyn FnMut(Event),
) -> Result<Status> {
    events(Event::Message("Querying printer status...".into()));
    let status = conn.status()?;
    events(Event::Status(status));
    if !status.is_ready() {
        let errors = status.errors();
        bail!(
            "the printer is not ready{}",
            if errors.is_empty() {
                String::new()
            } else {
                format!(": {}", errors.join(", "))
            }
        );
    }

    events(Event::Message("Configuring printer...".into()));
    conn.reset()?;
    conn.send(&protocol::print_parameters(
        status.tape_type,
        status.tape_width_mm,
        status.tape_length_mm,
        lines.len() as u32,
    ))?;
    conn.send(&protocol::page_mode_advanced(protocol::NO_PAGE_CHAINING))?;
    conn.send(&protocol::page_mode(0))?;
    conn.send(&protocol::page_margin(0))?;
    conn.send(&protocol::compression_rle())?;

    events(Event::Message(format!(
        "Sending image data ({} lines)...",
        lines.len()
    )));
    for (i, line) in lines.iter().enumerate() {
        conn.send(&protocol::raster_line(line))?;
        events(Event::Progress(i + 1, lines.len()));
    }

    events(Event::Message("Printing...".into()));
    conn.send(&protocol::print())?;
    let status = conn.read_status()?;
    events(Event::Status(status));
    if status.error != 0 {
        bail!("the printer reported: {}", status.errors().join(", "));
    }
    Ok(status)
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else if c != '\x01' && c != '\x02' {
            out.push(c);
        }
    }
    out
}

/// Run an interactive bluetoothctl command. Its non-interactive subcommands
/// return nothing on bluez 5.86, piping the command in works everywhere.
fn bluetoothctl(input: &str) -> Result<String> {
    let mut child = Command::new("bluetoothctl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("bluetoothctl (BlueZ) is required")?;
    child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(format!("{input}\n").as_bytes()));
    let output = child.wait_with_output()?;
    Ok(strip_ansi(&String::from_utf8_lossy(&output.stdout)))
}

fn scan(seconds: u32) {
    let _ = Command::new("bluetoothctl")
        .args(["--timeout", &seconds.to_string(), "scan", "on"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn printer_candidates() -> Result<Vec<BdAddr>> {
    Ok(bluetoothctl("devices")?
        .lines()
        .filter_map(|line| {
            // "Device 98:6E:E8:47:C9:A3 PT-P300BT4590"
            let mut fields = line
                .split_whitespace()
                .skip_while(|f| *f != "Device")
                .skip(1);
            let addr = fields.next()?;
            let name = fields.next()?;
            (name.starts_with("PT-P") && name.contains("BT"))
                .then(|| addr.parse().ok())
                .flatten()
        })
        .fold(Vec::new(), |mut acc, addr| {
            if !acc.contains(&addr) {
                acc.push(addr);
            }
            acc
        }))
}

/// The printer to use: the explicit address, else the one Brother printer
/// BlueZ knows (scanning once if it knows none).
pub fn find_printer(explicit: Option<&str>, log: &mut dyn FnMut(&str)) -> Result<BdAddr> {
    if let Some(addr) = explicit.filter(|a| !a.is_empty()) {
        return addr.parse();
    }

    let mut candidates = printer_candidates()?;
    if candidates.is_empty() {
        log("No known printer found. Scanning for nearby Brother label printers...");
        scan(5);
        candidates = printer_candidates()?;
    }
    match candidates.len() {
        0 => bail!("no Brother P-touch printer was discovered; pass --printer MAC or set PRINTLABEL_PRINTER"),
        1 => Ok(candidates[0]),
        _ => {
            let known: Vec<BdAddr> = candidates
                .iter()
                .copied()
                .filter(|addr| {
                    bluetoothctl(&format!("info {addr}"))
                        .map(|info| info.contains("Trusted: yes") || info.contains("Paired: yes"))
                        .unwrap_or(false)
                })
                .collect();
            if known.len() == 1 {
                return Ok(known[0]);
            }
            let list: Vec<String> = candidates.iter().map(ToString::to_string).collect();
            bail!(
                "several Brother label printers were found ({}); pass --printer MAC or set PRINTLABEL_PRINTER",
                list.join(", ")
            )
        }
    }
}

/// Wake the printer and make BlueZ aware of it before connecting.
pub fn prepare(addr: BdAddr) {
    scan(3);
    let _ = bluetoothctl(&format!("trust {addr}"));
    let _ = bluetoothctl(&format!("connect {addr}"));
    thread::sleep(Duration::from_secs(2));
}

/// Connect, retrying once after waking the printer up.
pub fn connect(addr: BdAddr) -> Result<Connection> {
    match Connection::open(addr) {
        Ok(conn) => Ok(conn),
        Err(_) => {
            prepare(addr);
            Connection::open(addr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses() {
        let addr: BdAddr = "98:6e:e8:47:c9:a3".parse().unwrap();
        assert_eq!(addr.to_string(), "98:6E:E8:47:C9:A3");
        assert!("98:6E:E8:47:C9".parse::<BdAddr>().is_err());
        assert!("zz:6E:E8:47:C9:A3".parse::<BdAddr>().is_err());
    }

    #[test]
    fn strips_colours() {
        assert_eq!(strip_ansi("\x1b[0;93mCHG\x1b[0m Device"), "CHG Device");
    }
}
