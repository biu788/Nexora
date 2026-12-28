//! Local packet deadlines. Interrupt time is shared by all processes on this host.
use crate::protocol::{PACKET_TTL, QUEUE_SIZE};
use bytes::Bytes;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use windows_sys::Win32::System::WindowsProgramming::QueryInterruptTimePrecise;

pub(crate) type Packet = (u64, Bytes);
const TTL: u64 = (PACKET_TTL.as_nanos() / 100) as u64;
static EXPIRED: AtomicU64 = AtomicU64::new(0);
static FULL: AtomicU64 = AtomicU64::new(0);

pub(crate) fn now() -> u64 {
    let mut ticks = 0;
    unsafe { QueryInterruptTimePrecise(&mut ticks) };
    ticks
}

pub(crate) fn take_drops() -> (u64, u64) {
    (EXPIRED.swap(0, Relaxed), FULL.swap(0, Relaxed))
}

pub(crate) fn add_drops(expired: u64, full: u64) {
    EXPIRED.fetch_add(expired, Relaxed);
    FULL.fetch_add(full, Relaxed);
}

pub(crate) fn diagnostics() -> Option<String> {
    let (expired, full) = take_drops();
    (expired != 0 || full != 0).then(|| format!("本地队列丢包 过期={expired} 队满={full}"))
}

fn fresh(at: u64, time: u64) -> bool {
    time.wrapping_sub(at) < TTL
}

pub(crate) fn valid(at: u64) -> bool {
    if fresh(at, now()) {
        return true;
    }
    EXPIRED.fetch_add(1, Relaxed);
    false
}

struct Buffer {
    items: VecDeque<Packet>,
    // A conservative lower bound: producers may timestamp packets before acquiring the lock.
    oldest: u64,
}

impl Buffer {
    fn prune(&mut self, time: u64) {
        if self.items.is_empty() || fresh(self.oldest, time) {
            return;
        }
        let len = self.items.len();
        self.oldest = u64::MAX;
        self.items.retain(|(at, _)| {
            if !fresh(*at, time) {
                return false;
            }
            self.oldest = self.oldest.min(*at);
            true
        });
        let removed = len - self.items.len();
        if removed != 0 {
            EXPIRED.fetch_add(removed as u64, Relaxed);
        }
    }
}

// A single notification covers the whole nonempty period.
type Queue = Arc<Mutex<Buffer>>;
pub(crate) struct Sender(Queue, async_channel::Sender<()>);
pub(crate) struct Receiver(Queue, async_channel::Receiver<()>);

pub(crate) fn channel() -> (Sender, Receiver) {
    let queue = Arc::new(Mutex::new(Buffer {
        items: VecDeque::with_capacity(QUEUE_SIZE),
        oldest: u64::MAX,
    }));
    let (tx, rx) = async_channel::bounded(1);
    (Sender(queue.clone(), tx), Receiver(queue, rx))
}

impl Sender {
    pub(crate) fn is_closed(&self) -> bool {
        self.1.is_closed()
    }
    pub(crate) async fn closed(&self) {
        self.1.closed().await
    }
    pub(crate) fn push(&self, packet: Packet) {
        let mut queue = self.0.lock().unwrap();
        let time = now();
        if !fresh(packet.0, time) {
            EXPIRED.fetch_add(1, Relaxed);
            return;
        }
        queue.prune(time);
        if queue.items.len() == QUEUE_SIZE {
            FULL.fetch_add(1, Relaxed);
            return;
        }
        queue.oldest = queue.oldest.min(packet.0);
        queue.items.push_back(packet);
        if queue.items.len() == 1 {
            let _ = self.1.try_send(());
        }
    }
}

impl Receiver {
    pub(crate) fn close(&self) {
        self.1.close();
    }
    pub(crate) fn is_closed(&self) -> bool {
        self.1.is_closed()
    }
    pub(crate) async fn recv(&self) -> Result<Packet, async_channel::RecvError> {
        loop {
            let packet = {
                let mut queue = self.0.lock().unwrap();
                let packet = queue.items.pop_front();
                if packet.is_some() && queue.items.is_empty() {
                    queue.oldest = u64::MAX;
                    // Drain an unconsumed wake before another producer can signal.
                    let _ = self.1.try_recv();
                }
                packet
            };
            if let Some(packet) = packet {
                if valid(packet.0) {
                    return Ok(packet);
                }
            } else {
                self.1.recv().await?;
            }
        }
    }
}
