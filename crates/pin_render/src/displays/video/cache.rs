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
                                decode_pair(&worker, i, request, &generation);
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
        if let Some(hit) = state
            .current
            .as_ref()
            .filter(|s| s.request.matches(&request))
        {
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
            // Keep the adjacent frame visible while a decode is in flight,
            // but never show frames from another clip or before a seek.
            let visible = [&state.next, &state.current]
                .into_iter()
                .flatten()
                .find(|s| {
                    Arc::ptr_eq(&s.request.clip, clip)
                        && (s.request.index == index
                            || s.request.index.checked_add(1) == Some(index))
                })
                .and_then(|s| s.frame.clone());
            state.pending = Some(request);
            let _ = self.wake.try_send(());
            visible
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_pair(slots: &Slots, slot: usize, request: Request, revision: &AtomicU32) {
    let mut next = request.clone();
    next.index += 1;
    {
        let mut guard = slots.lock().expect("video slots");
        let state = &mut guard[slot];
        if state
            .current
            .as_ref()
            .is_some_and(|s| s.request.matches(&request))
        {
            return;
        }
        if state
            .next
            .as_ref()
            .is_some_and(|s| s.request.matches(&request))
        {
            state.current = state.next.take();
        } else {
            drop(guard);
            let sample = request.decode();
            slots.lock().expect("video slots")[slot].current = Some(sample);
        }
    }
    revision.fetch_add(1, std::sync::atomic::Ordering::Release);
    if next.index < next.clip.data.frames.len() {
        let sample = next.decode();
        slots.lock().expect("video slots")[slot].next = Some(sample);
        revision.fetch_add(1, std::sync::atomic::Ordering::Release);
    }
}
