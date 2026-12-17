//! Traffic per program, from the counters the kernel keeps for each TCP connection.
//! Without root only the user's own programs are visible; UDP has no counters.
use super::*;
use std::{
    mem::{size_of, zeroed},
    time::{Duration, Instant},
};

const SOCK_DIAG: i32 = 4;
const BY_FAMILY: u16 = 20;
const INFO: u16 = 2;
/// All states except TIME_WAIT and LISTEN, which send nothing anymore.
const STATES: u32 = 0xfff & !(1 << 6) & !(1 << 10);
const HEAD: usize = 16;
const MSG: usize = 72;

#[derive(Clone, Debug, PartialEq)]
struct Sock {
    cookie: u64,
    inode: u32,
    local: bool,
    rx: u64,
    tx: u64,
}

struct Seen {
    pid: Option<u32>,
    rx: u64,
    tx: u64,
}

#[derive(Default)]
pub struct Traffic {
    start: Option<Instant>,
    socks: HashMap<u64, Seen>,
    sum: NetProcs,
    looked: Option<Instant>,
    /// Traffic inside the machine too; only for tests.
    inside: bool,
}

fn word(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn long(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// An `inet_diag_msg` followed by attributes.
fn parse(b: &[u8]) -> Option<Sock> {
    let v6 = *b.first()? == libc::AF_INET6 as u8;
    let n = if v6 { 16 } else { 4 };
    let (from, to) = (b.get(8..8 + n)?, b.get(24..24 + n)?);
    let mapped = |a: &[u8]| v6 && a[..10] == [0; 10] && a[10..12] == [255, 255];
    let home = |a: &[u8]| match v6 {
        true if mapped(a) => a[12] == 127,
        true => a == std::net::Ipv6Addr::LOCALHOST.octets(),
        false => a[0] == 127,
    };
    let mut out = Sock {
        cookie: long(b, 44)?,
        inode: word(b, 68)?,
        local: from == to || home(from) || home(to),
        rx: 0,
        tx: 0,
    };
    let mut at = MSG;
    while let Some(h) = word(b, at) {
        let (len, kind) = split(h);
        if len < 4 {
            break;
        }
        if kind == INFO {
            // tcpi_bytes_acked and tcpi_bytes_received
            (out.tx, out.rx) = (long(b, at + 4 + 120)?, long(b, at + 4 + 128)?);
        }
        at += (len as usize).next_multiple_of(4);
    }
    Some(out)
}

/// (length, kind) from the header of an attribute.
fn split(h: u32) -> (u16, u16) {
    let b = h.to_ne_bytes();
    (u16::from_ne_bytes([b[0], b[1]]), u16::from_ne_bytes([b[2], b[3]]))
}

/// All TCP connections with their counters; `None` if the kernel does not answer.
fn sockets() -> Option<Vec<Sock>> {
    let mut out = Vec::new();
    unsafe {
        let fd = libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, SOCK_DIAG);
        if fd < 0 {
            return None;
        }
        let fd = <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd);
        let raw = std::os::fd::AsRawFd::as_raw_fd(&fd);
        let wait = libc::timeval { tv_sec: 1, tv_usec: 0 };
        let n = size_of::<libc::timeval>() as u32;
        libc::setsockopt(raw, libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const wait).cast(), n);
        let mut to: libc::sockaddr_nl = zeroed();
        to.nl_family = libc::AF_NETLINK as u16;
        for family in [libc::AF_INET, libc::AF_INET6] {
            let mut q = [0u8; HEAD + 56];
            q[..4].copy_from_slice(&((HEAD + 56) as u32).to_ne_bytes());
            q[4..6].copy_from_slice(&BY_FAMILY.to_ne_bytes());
            let flags = (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16;
            q[6..8].copy_from_slice(&flags.to_ne_bytes());
            (q[16], q[17], q[18]) = (family as u8, libc::IPPROTO_TCP as u8, 1 << (INFO - 1));
            q[20..24].copy_from_slice(&STATES.to_ne_bytes());
            let len = size_of::<libc::sockaddr_nl>() as u32;
            if libc::sendto(raw, q.as_ptr().cast(), q.len(), 0, (&raw const to).cast(), len) < 0 {
                return None;
            }
            let mut buf = vec![0u8; 64 << 10];
            'dump: loop {
                let n = libc::recv(raw, buf.as_mut_ptr().cast(), buf.len(), 0);
                if n <= 0 {
                    return None;
                }
                let mut b = &buf[..n as usize];
                while let Some(len) = word(b, 0).map(|l| l as usize) {
                    if len < HEAD || len > b.len() {
                        break;
                    }
                    match u16::from_ne_bytes([b[4], b[5]]) as i32 {
                        libc::NLMSG_DONE => break 'dump,
                        // No IPv6 in the kernel: what was read stays.
                        libc::NLMSG_ERROR if family == libc::AF_INET => return None,
                        libc::NLMSG_ERROR => break 'dump,
                        _ => out.extend(parse(&b[HEAD..len])),
                    }
                    b = b.get(len.next_multiple_of(4)..).unwrap_or(&[]);
                }
            }
        }
    }
    Some(out)
}

impl Traffic {
    /// Bytes added up per PID since the first reading, with its time in milliseconds.
    pub fn read(&mut self) -> Option<(u64, NetProcs)> {
        let mut list = sockets()?;
        list.retain(|s| self.inside || !s.local);
        let first = self.start.is_none();
        let start = *self.start.get_or_insert_with(Instant::now);
        let fresh = list.iter().any(|s| s.inode != 0 && !self.socks.contains_key(&s.cookie));
        let unknown = self.socks.values().any(|s| s.pid.is_none());
        // Searching through /proc is expensive: for new connections, and rarely for those without an owner.
        let late = self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(30));
        let owner = if fresh || (unknown && late) {
            self.looked = Some(Instant::now());
            socket_owners()
        } else {
            HashMap::new()
        };
        let mut socks = HashMap::with_capacity(list.len());
        for s in list {
            let was = self.socks.remove(&s.cookie);
            let pid = was.as_ref().and_then(|w| w.pid);
            let pid = pid.or_else(|| owner.get(&(s.inode as u64)).copied());
            // What was transferred before we started: it is not known when.
            let old = match &was {
                Some(w) => (w.rx, w.tx),
                None if first => (s.rx, s.tx),
                None => (0, 0),
            };
            let seen = if let Some(p) = pid {
                let e = self.sum.entry(p).or_default();
                e.0 += s.rx.saturating_sub(old.0);
                e.1 += s.tx.saturating_sub(old.1);
                Seen { pid, rx: s.rx, tx: s.tx }
            } else {
                Seen { pid, rx: old.0, tx: old.1 }
            };
            socks.insert(s.cookie, seen);
        }
        self.socks = socks;
        if self.sum.len() > 2000 {
            self.sum.retain(|p, _| Path::new(&format!("/proc/{p}")).exists());
        }
        // +1: the first reading has a non-zero time too.
        Some((start.elapsed().as_millis() as u64 + 1, self.sum.clone()))
    }
}

pub fn traffic_state() -> Access {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };
    static CACHE: Mutex<Option<(Instant, Access)>> = Mutex::new(None);
    if let Ok(g) = CACHE.lock()
        && let Some((at, ref a)) = *g
        && at.elapsed() < Duration::from_secs(5)
    {
        return a.clone();
    }
    let state = if sockets().is_some() { Access::Fine } else { Access::Impossible };
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), state.clone()));
    }
    state
}

pub fn traffic_install() -> Result<(), String> {
    Err("not needed on Linux".into())
}

pub fn traffic_remove() -> Result<(), String> {
    traffic_install()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn traffic_of_one_connection() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut a = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (mut b, _) = l.accept().unwrap();
        let mut t = Traffic { inside: true, ..Default::default() };
        let me = std::process::id();
        let of = |v: &HashMap<u32, (u64, u64)>| v.get(&me).copied().unwrap_or_default();
        let was = of(&t.read().unwrap().1);
        a.write_all(&vec![7; 300_000]).unwrap();
        b.read_exact(&mut vec![0; 300_000]).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let now = of(&t.read().unwrap().1);
        assert!(now.0 - was.0 >= 300_000 && now.1 - was.1 >= 300_000, "{was:?} {now:?}");
        let mut out = Traffic::default();
        out.read().unwrap();
        a.write_all(&[7; 50_000]).unwrap();
        b.read_exact(&mut [0; 50_000]).unwrap();
        assert_eq!(of(&out.read().unwrap().1), (0, 0), "internal traffic is not counted");
    }
}
