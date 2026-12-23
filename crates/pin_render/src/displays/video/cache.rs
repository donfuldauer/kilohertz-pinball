//! Native streams keep a single latest request per video layer. A slow
//! decoder never queues stale draws or holds the slot lock while decoding.
//! On the browser, misses beyond the preload budget decode just the sought
//! frame, once per frame change. Portable tables should prefer resident SD.
//! A frame that cannot be decoded is not tried again while it is shown: the
//! last good picture of the same playback run stands in for it.
use super::{Clip, SLOTS, VideoFrame};
use std::sync::{Arc, Mutex, atomic::AtomicU32};

/// Clip time (ms) one forward step of playback skips at most, exclusive: a
/// presentation rate down to about 10 Hz still plays on.
const MAX_SKIP_MS: u64 = 100;

#[derive(Clone)]
struct Request {
    clip: Arc<Clip>,
    index: usize,
}

impl Request {
    fn matches(&self, other: &Self) -> bool {
        self.index == other.index && Arc::ptr_eq(&self.clip, &other.clip)
    }

    /// Whether playback that last asked for `self` reaches `index` of `clip`
    /// by playing on, not by a seek: the same frame, the next one, or a step
    /// that skips less than [`MAX_SKIP_MS`] of the clip.
    ///
    /// Presentation slower than the clip skips frames on every sample, so
    /// the bound is clip time and not a frame count: three frames are 50 ms
    /// at 60 fps but a visible jump at 10 fps. A step backwards is always a
    /// seek, also when a repeating scene wraps to the clip's start: the last
    /// picture must not flash over the new pass.
    fn plays_on_to(&self, clip: &Arc<Clip>, index: usize) -> bool {
        Arc::ptr_eq(&self.clip, clip)
            && index.checked_sub(self.index).is_some_and(|step| {
                let skipped = step.saturating_sub(1) as u64;
                skipped * 1000 * u64::from(clip.data.den) < MAX_SKIP_MS * u64::from(clip.data.num)
            })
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
    /// The picture to show for `request`: its own, or an older one of the
    /// same playback run when it could not be decoded.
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

    /// Whether `request` lies in the current run: playback has only moved
    /// forward since ([`Request::plays_on_to`]), so its late result is still
    /// worth showing.
    fn in_run(&self, request: &Request) -> bool {
        self.latest.as_ref().is_some_and(|r| {
            Arc::ptr_eq(&r.clip, &request.clip)
                && (self.run_start..=r.index).contains(&request.index)
        })
    }

    /// The newest picture up to frame `index` of `clip` that belongs to the
    /// current run or to the frame just before `index`.
    fn newest(&self, clip: &Arc<Clip>, index: usize) -> Option<VideoFrame> {
        [&self.next, &self.current]
            .into_iter()
            .flatten()
            .filter(|s| {
                s.request.index <= index
                    && (self.in_run(&s.request)
                        || (Arc::ptr_eq(&s.request.clip, clip)
                            && s.request.index.checked_add(1) == Some(index)))
            })
            .filter_map(|s| Some((s.request.index, s.frame.as_ref()?)))
            .max_by_key(|(i, _)| *i)
            .map(|(_, frame)| frame.clone())
    }

    /// Lets the last good picture stand in for a frame that failed to decode.
    fn hold_if_failed(&self, sample: &mut Sample) {
        if sample.frame.is_none() {
            sample.frame = self.newest(&sample.request.clip, sample.request.index);
        }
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
            let continues = state
                .latest
                .as_ref()
                .is_some_and(|r| r.plays_on_to(clip, index));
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
            let mut sample = request.decode();
            if sample.frame.is_none() {
                sample.frame = state
                    .current
                    .take()
                    .filter(|s| s.request.plays_on_to(clip, index))
                    .and_then(|s| s.frame);
            }
            let frame = sample.frame.clone();
            state.current = Some(sample);
            frame
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Keep the adjacent frame, or the newest one of this playback
            // run, visible while a decode is in flight, but never show
            // frames from another clip or before a seek.
            let visible = state.newest(clip, index);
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
            let mut sample = decode(request.clone());
            let mut guard = slots.lock().expect("video slots");
            let state = &mut guard[slot];
            if !state.in_run(&request) {
                return;
            }
            state.hold_if_failed(&mut sample);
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
        let mut sample = decode(next);
        let mut guard = slots.lock().expect("video slots");
        let state = &mut guard[slot];
        // Playback may have advanced to the prefetched frame while decoding.
        if state.wants(&request) || state.in_run(&sample.request) {
            state.hold_if_failed(&mut sample);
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
        stream_at(10, 11)
    }

    /// `count` frames at `fps`; the red channel of frame `i` is `i`.
    fn stream_at(fps: u32, count: u8) -> Arc<Clip> {
        let mut data = b"KPV1".to_vec();
        for v in [4u32, 4, fps, 1, u32::from(count)] {
            data.extend(v.to_le_bytes());
        }
        for i in 0..count {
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

    fn empty() -> Cache {
        Cache {
            slots: Slots::default(),
            revision: Arc::default(),
            wake: std::sync::mpsc::sync_channel(1).0,
        }
    }

    /// Presentation slower than the clip skips frames on every sample. That
    /// is still playback, whether a decode ends before the next sample
    /// (`late` = false) or only after it.
    #[test]
    fn video_playback_that_skips_frames_stays_visible() {
        for (fps, step) in [(60, 2), (60, 3), (60, 6), (30, 2), (30, 3)] {
            for late in [false, true] {
                let clip = stream_at(fps, 40);
                let cache = empty();
                let label = format!("{fps} fps, step {step}, late {late}");
                assert!(cache.sample(0, &clip, 0).is_none());
                let mut last = 0;
                let mut index = step;
                let mut cold = late;
                while index < 40 {
                    let mut seen = None;
                    if late {
                        let mut sampled = false;
                        run(&cache, |request| {
                            if !std::mem::replace(&mut sampled, true) {
                                seen = cache.sample(0, &clip, index);
                            }
                            request.decode()
                        });
                    } else {
                        run(&cache, Request::decode);
                        seen = cache.sample(0, &clip, index);
                    }
                    // Only the first cold decode has nothing to show.
                    if !std::mem::take(&mut cold) {
                        let seen = seen.unwrap_or_else(|| panic!("{label}: blank at {index}"));
                        let picture = usize::from(seen.image().pixel(0, 0)[0]);
                        assert!((last..=index).contains(&picture), "{label}: {picture}");
                        // Never older than the last two samples.
                        assert!(picture + 2 * step >= index, "{label}: {picture} at {index}");
                        last = picture;
                    }
                    index += step;
                }
                assert!(last > 0, "{label}: froze");
            }
        }
    }

    #[test]
    fn video_jump_beyond_a_skipped_frame_shows_nothing_until_decoded() {
        // (fps, from, to): a long step, a small step back, the loop end.
        for (fps, from, to) in [(60, 2, 9), (30, 2, 6), (10, 2, 5), (60, 9, 7), (60, 39, 2)] {
            let clip = stream_at(fps, 40);
            let cache = empty();
            assert!(cache.sample(0, &clip, from).is_none());
            run(&cache, Request::decode);
            assert!(cache.sample(0, &clip, from).is_some());
            assert!(
                cache.sample(0, &clip, to).is_none(),
                "{fps} fps: {from} -> {to}"
            );
            run(&cache, Request::decode);
            let shown = cache.sample(0, &clip, to).unwrap();
            assert_eq!(usize::from(shown.image().pixel(0, 0)[0]), to);
        }
    }

    /// Decodes like [`Request::decode`], except that the `bad` frames fail.
    fn failing(bad: &[usize]) -> impl FnMut(Request) -> Sample {
        move |request| {
            if bad.contains(&request.index) {
                Sample {
                    request,
                    frame: None,
                }
            } else {
                request.decode()
            }
        }
    }

    fn shown(cache: &Cache, clip: &Arc<Clip>, index: usize) -> Option<u8> {
        cache
            .sample(0, clip, index)
            .map(|f| f.image().pixel(0, 0)[0])
    }

    #[test]
    fn video_failed_prefetch_holds_the_last_good_frame() {
        let clip = stream();
        let cache = empty();
        let mut decode = failing(&[5, 6]);
        let mut decoded = Vec::new();
        assert_eq!(shown(&cache, &clip, 4), None);
        for index in 4..=7 {
            run(&cache, |request| {
                decoded.push(request.index);
                decode(request)
            });
            // Decoded, and again while the picture stays on the frame.
            let held = if index == 7 { 7 } else { 4 };
            assert_eq!(shown(&cache, &clip, index), Some(held), "frame {index}");
            assert_eq!(shown(&cache, &clip, index), Some(held), "frame {index}");
            assert!(
                cache.slots.lock().unwrap()[0].pending.is_none(),
                "frame {index} is not decoded again"
            );
            // The next frame, before the worker gets to it.
            let next = if index >= 6 { index as u8 + 1 } else { 4 };
            assert_eq!(shown(&cache, &clip, index + 1), Some(next));
        }
        assert_eq!(decoded, [4, 5, 6, 7, 8], "each frame decoded once");
    }

    #[test]
    fn video_failed_frame_after_a_skip_holds_the_last_good_frame() {
        let clip = stream_at(60, 40);
        let cache = empty();
        assert_eq!(shown(&cache, &clip, 4), None);
        run(&cache, Request::decode);
        assert_eq!(shown(&cache, &clip, 7), Some(5));
        run(&cache, failing(&[7, 8]));
        assert_eq!(shown(&cache, &clip, 7), Some(5));
        assert_eq!(shown(&cache, &clip, 9), Some(5));
    }

    #[test]
    fn video_failed_frame_after_a_seek_or_clip_change_shows_nothing() {
        let clip = stream();
        let other = stream();
        for (target, index) in [(&clip, 9), (&clip, 1), (&other, 4)] {
            let cache = empty();
            assert_eq!(shown(&cache, &clip, 4), None);
            run(&cache, Request::decode);
            assert_eq!(shown(&cache, target, index), None);
            run(&cache, failing(&[index]));
            assert_eq!(shown(&cache, target, index), None);
        }
    }
}
