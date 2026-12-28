//! Event timestamps are captured before queuing so midnight rotation follows local event time.
use chrono::{DateTime, FixedOffset, Local};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::{Mutex, mpsc},
    thread,
};

type Entry = (DateTime<FixedOffset>, String);
fn append(root: &Path, (time, text): Entry) -> io::Result<()> {
    let dir = root.join("logs");
    fs::create_dir_all(&dir)?;
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(time.format("%Y-%m-%d.log").to_string()))?;
    writeln!(
        log,
        "{}  {}",
        time.format("%Y-%m-%d %H:%M:%S %:z"),
        text.replace(['\r', '\n'], " ")
    )
}
pub fn write(root: &Path, text: String) -> io::Result<()> {
    append(root, (Local::now().fixed_offset(), text))
}

struct Sink {
    queue: mpsc::SyncSender<Entry>,
    missed: usize,
    worker: thread::JoinHandle<()>,
}
pub struct Journal(Mutex<Option<Sink>>);
impl Journal {
    pub fn open(root: &Path, addr: std::net::SocketAddr) -> io::Result<Self> {
        write(
            root,
            format!("服务器启动 Nexora Server {} UDP {addr}", crate::VERSION),
        )?;
        let (queue, rx) = mpsc::sync_channel(4096);
        let path = root.to_owned();
        let worker = thread::Builder::new()
            .name("server-log".into())
            .spawn(move || {
                let mut lost = 0usize;
                for (time, msg) in rx {
                    if lost > 0
                        && append(&path, (time, format!("日志写入失败，遗漏 {lost} 条记录")))
                            .is_ok()
                    {
                        lost = 0;
                    }
                    if append(&path, (time, msg)).is_err() {
                        lost += 1;
                    }
                }
            })?;
        Ok(Self(Mutex::new(Some(Sink {
            queue,
            worker,
            missed: 0,
        }))))
    }
    pub fn record(&self, msg: String) {
        let mut lock = self.0.lock().unwrap();
        let Some(s) = lock.as_mut() else { return };
        let now = Local::now().fixed_offset();
        if s.missed > 0
            && s.queue
                .try_send((now, format!("日志队列已满，遗漏 {} 条记录", s.missed)))
                .is_ok()
        {
            s.missed = 0;
        }
        if s.queue.try_send((now, msg)).is_err() {
            s.missed += 1;
        }
    }
    pub fn finish(&self) {
        let sink = self.0.lock().unwrap().take();
        if let Some(s) = sink {
            let now = Local::now().fixed_offset();
            if s.missed > 0 {
                let _ = s
                    .queue
                    .send((now, format!("日志队列已满，遗漏 {} 条记录", s.missed)));
            }
            let _ = s.queue.send((now, "服务器停止".to_owned()));
            drop(s.queue);
            let _ = s.worker.join();
        }
    }
}
impl Drop for Journal {
    fn drop(&mut self) {
        self.finish()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotation_and_single_line() {
        let temp = tempfile::tempdir().unwrap();
        for at in ["2026-05-02T23:59:59+08:00", "2026-05-03T00:00:00+08:00"] {
            append(
                temp.path(),
                (
                    DateTime::parse_from_rfc3339(at).unwrap(),
                    "登录\r\n测试".to_owned(),
                ),
            )
            .unwrap();
            let text =
                fs::read_to_string(temp.path().join(format!("logs/{}.log", &at[..10]))).unwrap();
            assert_eq!(
                text,
                format!("{} {} +08:00  登录  测试\n", &at[..10], &at[11..19])
            );
        }
    }
}
