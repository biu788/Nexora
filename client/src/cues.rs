use nexora::client::Snapshot;
use std::{
    f32::consts::TAU,
    sync::mpsc::{SyncSender, sync_channel},
};
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cue {
    Join,
    Leave,
}

// Each snapshot includes the local user. Coalesce a batch of changes into
// at most one sound per direction, and take a fresh baseline on reconnect.
fn changes(before: Option<&Snapshot>, after: Option<&Snapshot>) -> (bool, bool) {
    let (old, new) = match (before, after) {
        (None, Some(s)) => return (!s.reconnecting, false),
        (Some(_), None) => return (false, true),
        (Some(a), Some(b)) if !a.reconnecting && !b.reconnecting && a.subnet == b.subnet => (a, b),
        _ => return (false, false),
    };
    if old.ip == new.ip && old.peers.shares_order(&new.peers) {
        return (false, false);
    }
    let added = |a: &Snapshot, b: &Snapshot| {
        a.peers
            .iter()
            .any(|p| p.ip != a.ip && (p.ip == b.ip || b.peers.by_ip(p.ip).is_none()))
    };
    (added(new, old), added(old, new))
}

// Short two-tone PCM cues in the same style as Sonora. No device is opened
// until the first sound, and the client needs no external audio files.
fn wave(cue: Cue) -> Vec<u8> {
    const RATE: u32 = 24000;
    const SAMPLES: u32 = RATE * 270 / 1000;
    let (a, b) = match cue {
        Cue::Join => (523., 784.),
        Cue::Leave => (659., 440.),
    };
    let mut wav = Vec::with_capacity(44 + SAMPLES as usize * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + SAMPLES * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((SAMPLES * 2).to_le_bytes());
    let tone = |t: f32, hz: f32, length: f32| {
        if !(0.0..length).contains(&t) {
            return 0.;
        }
        let phase = TAU * hz * t;
        let fade = 1. - t / length;
        let gain = (t / 0.006).min(1.) * fade * fade;
        gain * (phase.sin() + 0.14 * fade * (2. * phase).sin())
    };
    for n in 0..SAMPLES {
        let t = n as f32 / RATE as f32;
        let sample = tone(t, a, 0.154) + tone(t - 0.09, b, 0.18);
        wav.extend(((sample * 4400.) as i16).to_le_bytes());
    }
    wav
}

pub(super) struct Player(Option<SyncSender<Cue>>);
impl Player {
    pub(super) fn new() -> Self {
        let (tx, rx) = sync_channel(3);
        let _ = std::thread::Builder::new()
            .name("nexora-cues".into())
            .spawn(move || {
                let join = wave(Cue::Join);
                let leave = wave(Cue::Leave);
                while let Ok(cue) = rx.recv() {
                    let wav = if cue == Cue::Join { &join } else { &leave };
                    // Synchronous playback keeps the memory valid until WinMM returns.
                    unsafe {
                        PlaySoundW(
                            wav.as_ptr().cast(),
                            std::ptr::null_mut(),
                            SND_MEMORY | SND_SYNC | SND_NODEFAULT,
                        );
                    }
                }
            });
        Self(Some(tx))
    }
    pub(super) fn silence(&mut self) {
        self.0.take();
    }
    pub(super) fn update(&self, before: Option<&Snapshot>, after: Option<&Snapshot>) {
        let Some(tx) = &self.0 else { return };
        let (joined, left) = changes(before, after);
        if left {
            let _ = tx.try_send(Cue::Leave);
        }
        if joined {
            let _ = tx.try_send(Cue::Join);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexora::protocol::Peer;
    #[test]
    fn only_membership_changes_trigger_cues() {
        let snapshot = |ids: &[u8]| {
            let mut s = Snapshot::default();
            s.ip = 1;
            s.peers = ids
                .iter()
                .map(|&ip| Peer {
                    ip,
                    name: ip.to_string(),
                    ms: None,
                    loss_tenths: None,
                    details: None,
                })
                .collect();
            s
        };
        let a = snapshot(&[1, 2]);
        let mut b = snapshot(&[1, 2, 3, 4]);
        assert_eq!(changes(None, Some(&b)), (true, false));
        assert_eq!(changes(Some(&a), Some(&b)), (true, false));
        assert_eq!(changes(Some(&b), Some(&a)), (false, true));
        assert_eq!(changes(Some(&a), None), (false, true));
        assert_eq!(changes(Some(&a), Some(&snapshot(&[1, 4]))), (true, true));
        assert_eq!(changes(Some(&a), Some(&snapshot(&[2, 1]))), (false, false));
        assert_eq!(
            changes(Some(&snapshot(&[2, 1])), Some(&snapshot(&[1]))),
            (false, true)
        );
        let before = b.clone();
        b.up = 70;
        assert_eq!(changes(Some(&before), Some(&b)), (false, false));
        b.peers = b
            .peers
            .iter()
            .cloned()
            .map(|mut peer| {
                peer.ms = Some(70);
                peer
            })
            .collect();
        assert_eq!(
            changes(Some(&b), Some(&snapshot(&[1, 4, 2, 3]))),
            (false, false)
        );
        b.reconnecting = true;
        assert_eq!(changes(Some(&b), Some(&a)), (false, false));
        assert_eq!(changes(Some(&a), Some(&b)), (false, false));
    }
    #[test]
    fn tray_exit_suppresses_disconnect_sound() {
        let (tx, rx) = sync_channel(3);
        let mut player = Player(Some(tx));
        let online = Snapshot::default();
        player.update(Some(&online), None);
        assert_eq!(rx.try_recv(), Ok(Cue::Leave));
        player.silence();
        player.update(Some(&online), None);
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn distinct_pcm_cues_have_valid_lengths() {
        let join = wave(Cue::Join);
        let leave = wave(Cue::Leave);
        assert_ne!(join, leave);
        for wav in [join, leave] {
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(wav.len(), 44 + 24000 * 270 / 1000 * 2);
            assert_eq!(
                u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize,
                wav.len() - 44
            );
            assert_eq!(&wav[wav.len() - 2..], &[0, 0]);
        }
    }
}
