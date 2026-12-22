//! Native streams keep a single latest request per video layer. A slow
//! decoder never queues stale draws or holds the slot lock while decoding.
//! On the browser, misses beyond the preload budget decode just the sought
//! frame, once per frame change. Portable tables should prefer resident SD.
use super::{Clip, SLOTS, VideoFrame};
use std::sync::{Arc, Mutex, atomic::AtomicU32};

#[derive(Clone)]
struct Request {
    clip: Arc<Clip>,
    index: usize,
}

impl Request {
    fn matches(&self, other: &Self) -> bool {
        self.index == other.index && Arc::ptr_eq(&self.clip, &other.clip)
    }

    fn decode(self) -> Sample {
        let frame = match self.clip.data.decode_frame(self.index) {
            Ok(image) => Some(VideoFrame(Arc::new(image))),
            Err(e) => {
                eprintln!("display video: {e}");
                None
            }
        };
        Sample {
            request: self,
            frame,
        }
    }
}

struct Sample {
    request: Request,
    frame: Option<VideoFrame>,
}

#[derive(Default)]
struct Slot {
    current: Option<Sample>,
    #[cfg(not(target_arch = "wasm32"))]
    next: Option<Sample>,
    #[cfg(not(target_arch = "wasm32"))]
    pending: Option<Request>,
    #[cfg(not(target_arch = "wasm32"))]
    latest: Option<Request>,
    /// First frame of the unbroken forward playback that reached `latest`.
    /// A seek, another clip or a hit starts a new run.
    #[cfg(not(target_arch = "wasm32"))]
    run_start: usize,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pause: Option<WorkerPause>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Slot {
    fn wants(&self, request: &Request) -> bool {
        self.latest.as_ref().is_some_and(|r| r.matches(request))
    }

    /// Whether playback asked for `request` and has only moved forward frame
    /// by frame since, so its late result is still worth showing.
    fn in_run(&self, request: &Request) -> bool {
        self.latest.as_ref().is_some_and(|r| {
            Arc::ptr_eq(&r.clip, &request.clip)
                && (self.run_start..=r.index).contains(&request.index)
        })
    }
}

type Slots = Arc<Mutex<[Slot; SLOTS]>>;

pub(super) struct Cache {
    slots: Slots,
    pub(super) revision: Arc<AtomicU32>,
    #[cfg(not(target_arch = "wasm32"))]
    wake: std::sync::mpsc::SyncSender<()>,
}

impl Cache {
    pub(super) fn new() -> Result<Self, String> {
        let slots = Slots::default();
        let revision = Arc::new(AtomicU32::new(0));
        #[cfg(not(target_arch = "wasm32"))]
        let wake = {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            let worker = Arc::clone(&slots);
            let generation = Arc::clone(&revision);
            // Closing the last bank sender retires the worker. It owns no
            // VFS, renderer, GPU handle or strong reference back to the bank.
            std::thread::Builder::new()
                .name("kp-video".into())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        for i in 0..SLOTS {
                            let request = worker.lock().expect("video slots")[i].pending.take();
                            if let Some(request) = request {
                                decode_pair(&worker, i, request, &generation, Request::decode);
                            }
                        }
                    }
                })
                .map_err(|e| format!("starting video decoder: {e}"))?;
            tx
        };
        Ok(Self {
            slots,
            revision,
            #[cfg(not(target_arch = "wasm32"))]
            wake,
        })
    }

    pub(super) fn sample(&self, slot: usize, clip: &Arc<Clip>, index: usize) -> Option<VideoFrame> {
        let request = Request {
            clip: Arc::clone(clip),
            index,
        };
        let mut slots = self.slots.lock().ok()?;
        let state = slots.get_mut(slot)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Even a hit supersedes queued work and any decode outside the lock.
            let continues = state.latest.as_ref().is_some_and(|r| {
                Arc::ptr_eq(&r.clip, clip)
                    && (r.index == index || r.index.checked_add(1) == Some(index))
            });
            if !continues {
                state.run_start = index;
            }
            state.latest = Some(request.clone());
        }
        if let Some(hit) = state
            .current
            .as_ref()
            .filter(|s| s.request.matches(&request))
        {
            // Returning to the displayed frame cancels both queued and
            // in-flight seeks. Their results must never evict this hit.
            #[cfg(not(target_arch = "wasm32"))]
            {
                state.pending = None;
                state.run_start = index;
            }
            return hit.frame.clone();
        }
        #[cfg(target_arch = "wasm32")]
        {
            let sample = request.decode();
            let frame = sample.frame.clone();
            state.current = Some(sample);
            frame
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Keep the adjacent frame, or the newest one of this playback
            // run, visible while a decode is in flight, but never show
            // frames from another clip or before a seek.
            let visible = [&state.next, &state.current]
                .into_iter()
                .flatten()
                .filter(|s| {
                    state.in_run(&s.request)
                        || (Arc::ptr_eq(&s.request.clip, clip)
                            && s.request.index.checked_add(1) == Some(index))
                })
                .max_by_key(|s| s.request.index)
                .and_then(|s| s.frame.clone());
            state.pending = Some(request);
            let _ = self.wake.try_send(());
            visible
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_pair(
    slots: &Slots,
    slot: usize,
    request: Request,
    revision: &AtomicU32,
    mut decode: impl FnMut(Request) -> Sample,
) {
    let mut next = request.clone();
    next.index += 1;
    {
        let mut guard = slots.lock().expect("video slots");
        let state = &mut guard[slot];
        if !state.wants(&request)
            || state
                .current
                .as_ref()
                .is_some_and(|s| s.request.matches(&request))
        {
            return;
        }
        let ready = state
            .next
            .as_ref()
            .is_some_and(|s| s.request.matches(&request));
        if ready {
            state.current = state.next.take();
            state.pending = None;
        } else {
            #[cfg(test)]
            let pause = state.pause.take();
            drop(guard);
            #[cfg(test)]
            let _completion = pause.map(WorkerPause::wait);
            let sample = decode(request.clone());
            let mut guard = slots.lock().expect("video slots");
            let state = &mut guard[slot];
            if !state.in_run(&request) {
                return;
            }
            state.current = Some(sample);
            if state.wants(&request) {
                state.pending = None;
            } else if !state.wants(&next) {
                // Playback is already past the next frame: decode the queued
                // latest request instead of prefetching.
                revision.fetch_add(1, std::sync::atomic::Ordering::Release);
                return;
            }
        }
    }
    revision.fetch_add(1, std::sync::atomic::Ordering::Release);
    if next.index < next.clip.data.frames.len() {
        let sample = decode(next);
        let mut guard = slots.lock().expect("video slots");
        let state = &mut guard[slot];
        // Playback may have advanced to the prefetched frame while decoding.
        if state.wants(&request) || state.in_run(&sample.request) {
            state.next = Some(sample);
            revision.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
use std::sync::mpsc::{self, Receiver, Sender};

#[cfg(all(test, not(target_arch = "wasm32")))]
struct WorkerPause {
    started: Sender<()>,
    resume: Receiver<()>,
    finished: Sender<()>,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl WorkerPause {
    fn wait(self) -> Sender<()> {
        self.started.send(()).unwrap();
        let _ = self.resume.recv();
        // Dropping the sender signals completion, including a stale result.
        self.finished
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl Cache {
    /// Pause a cold miss after the worker picks it up but before decoding.
    pub(super) fn pause_miss(&self, slot: usize) -> impl FnOnce(&mut dyn FnMut()) {
        let (started, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        self.slots.lock().unwrap()[slot].pause = Some(WorkerPause {
            started,
            resume,
            finished,
        });
        move |during| {
            ready.recv().unwrap();
            during();
            release.send(()).unwrap();
            assert!(done.recv().is_err());
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn stream() -> Arc<Clip> {
        let mut data = b"KPV1".to_vec();
        for v in [4u32, 4, 10, 1, 11] {
            data.extend(v.to_le_bytes());
        }
        for i in 0..11 {
            let bytes = super::super::tests::picture([i, 0, 0], false);
            data.extend((bytes.len() as u32).to_le_bytes());
            data.extend(bytes);
        }
        Arc::new(Clip {
            data: super::super::VideoClip::parse(data).unwrap(),
            resident: vec![],
        })
    }

    // Drive the worker synchronously, interleaving sample() while the slot
    // lock is dropped. No scheduling assumptions or timing thresholds.
    fn primed(clip: &Arc<Clip>) -> Cache {
        let cache = Cache {
            slots: Slots::default(),
            revision: Arc::default(),
            wake: std::sync::mpsc::sync_channel(1).0,
        };
        assert!(cache.sample(0, clip, 2).is_none());
        run(&cache, Request::decode);
        cache
    }

    fn run(cache: &Cache, decode: impl FnMut(Request) -> Sample) {
        let request = cache.slots.lock().unwrap()[0].pending.take().unwrap();
        decode_pair(&cache.slots, 0, request, &cache.revision, decode);
    }

    #[test]
    fn video_hit_cancels_pending_and_inflight_seeks() {
        let clip = stream();
        let cache = primed(&clip);
        let original = cache.sample(0, &clip, 2).unwrap();
        let revision = cache.revision.load(Ordering::Acquire);
        assert!(cache.sample(0, &clip, 9).is_none());
        assert_eq!(cache.sample(0, &clip, 2).unwrap(), original);
        assert!(cache.slots.lock().unwrap()[0].pending.is_none());

        assert!(cache.sample(0, &clip, 9).is_none());
        run(&cache, |seek| {
            assert_eq!(seek.index, 9);
            assert_eq!(cache.sample(0, &clip, 2).unwrap(), original);
            seek.decode()
        });
        assert_eq!(cache.revision.load(Ordering::Acquire), revision);
        assert_eq!(cache.sample(0, &clip, 2).unwrap(), original);
        assert_eq!(cache.sample(0, &clip, 3).unwrap().image().pixel(0, 0)[0], 3);
    }

    #[test]
    fn video_prefetch_rechecks_clip_and_preserves_adjacent_playback() {
        let clip = stream();
        let other = stream();
        let cache = primed(&clip);
        assert!(cache.sample(0, &clip, 9).is_none());
        run(&cache, |seek| {
            if seek.index == 10 {
                assert!(cache.sample(0, &other, 9).is_none());
            }
            seek.decode()
        });
        let guard = cache.slots.lock().unwrap();
        assert_ne!(guard[0].next.as_ref().unwrap().request.index, 10);
        drop(guard);
        run(&cache, |seek| {
            if seek.index == 10 {
                let adjacent = cache.sample(0, &other, 10).unwrap();
                assert_eq!(adjacent.image().pixel(0, 0)[0], 9);
            }
            seek.decode()
        });
        assert_eq!(
            cache.sample(0, &other, 10).unwrap().image().pixel(0, 0)[0],
            10
        );
        run(&cache, |_| panic!("prefetched frame should be promoted"));
        assert_eq!(
            cache.sample(0, &other, 10).unwrap().image().pixel(0, 0)[0],
            10
        );
    }

    /// Plays frames 0.. with every decode spanning `span` frame intervals
    /// and returns the sampled frame and the picture seen at each step.
    fn play_slowly(span: usize) -> Vec<(usize, Option<u8>)> {
        let clip = stream();
        let cache = Cache {
            slots: Slots::default(),
            revision: Arc::default(),
            wake: std::sync::mpsc::sync_channel(1).0,
        };
        let mut index = 0;
        let mut seen = Vec::new();
        assert!(cache.sample(0, &clip, index).is_none());
        while index < 10 {
            run(&cache, |request| {
                for _ in 0..span {
                    index = (index + 1).min(10);
                    let frame = cache.sample(0, &clip, index);
                    seen.push((index, frame.map(|f| f.image().pixel(0, 0)[0])));
                }
                request.decode()
            });
        }
        seen
    }

    #[test]
    fn video_sequential_playback_shows_frames_when_decoding_is_slow() {
        for span in 1..=3 {
            let seen = play_slowly(span);
            // Only the first cold decode has nothing to show.
            let (cold, playing) = seen.split_at(span);
            assert!(cold.iter().all(|(_, p)| p.is_none()), "{seen:?}");
            assert!(!playing.is_empty());
            let mut last = 0;
            for &(index, picture) in playing {
                let picture = picture.unwrap_or_else(|| panic!("span {span}: {seen:?}"));
                assert!(usize::from(picture) <= index, "span {span}: {seen:?}");
                assert!(picture >= last, "span {span} went back: {seen:?}");
                last = picture;
            }
            assert!(last > 0, "span {span} froze: {seen:?}");
        }
    }

    #[test]
    fn video_late_decode_is_discarded_after_a_seek_or_clip_change() {
        let clip = stream();
        let other = stream();
        // Playback moves on by one frame, then jumps while 5 is decoding.
        for (target, index) in [(&clip, 9), (&clip, 2), (&other, 6), (&other, 7)] {
            let cache = primed(&clip);
            let revision = cache.revision.load(Ordering::Acquire);
            assert!(cache.sample(0, &clip, 5).is_none());
            run(&cache, |request| {
                assert_eq!(request.index, 5);
                assert!(cache.sample(0, &clip, 6).is_none());
                cache.sample(0, target, index);
                request.decode()
            });
            assert_eq!(cache.revision.load(Ordering::Acquire), revision);
            let shown = cache.sample(0, target, index);
            assert_eq!(shown.is_some(), Arc::ptr_eq(target, &clip) && index == 2);
        }
    }

    #[test]
    fn video_hit_after_a_step_forward_discards_the_earlier_decode() {
        let clip = stream();
        let cache = primed(&clip);
        let original = cache.sample(0, &clip, 2).unwrap();
        assert!(cache.sample(0, &clip, 1).is_none());
        run(&cache, |request| {
            assert_eq!(request.index, 1);
            assert_eq!(cache.sample(0, &clip, 2).unwrap(), original);
            request.decode()
        });
        assert_eq!(cache.sample(0, &clip, 2).unwrap(), original);
    }
}
