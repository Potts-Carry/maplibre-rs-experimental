//! The threads that finish encoders, shared by every map of the process.

use std::{
    any::Any,
    panic::{catch_unwind, resume_unwind, AssertUnwindSafe},
    sync::{
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex, OnceLock,
    },
};

/// More threads than this wait for the longest pass.
const MOST_THREADS: usize = 4;

type Finished = Result<wgpu::CommandBuffer, Box<dyn Any + Send>>;

struct Job {
    encoder: wgpu::CommandEncoder,
    place: usize,
    done: Sender<(usize, Finished)>,
}

/// Threads waiting for encoders to finish.
pub(super) struct Pool(Sender<Job>);

/// The threads of this process, started on first use; `None` where there is no core to spare.
pub(super) fn pool() -> Option<&'static Pool> {
    static POOL: OnceLock<Option<Pool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        Pool::start((cores / 2).min(MOST_THREADS))
    })
    .as_ref()
}

impl Pool {
    fn start(threads: usize) -> Option<Self> {
        let (jobs, waiting) = channel();
        let waiting = Arc::new(Mutex::new(waiting));
        let mut started = 0usize;
        for _ in 0..threads {
            let waiting = Arc::clone(&waiting);
            let thread = std::thread::Builder::new()
                .name("maplibre-encode".to_owned())
                .spawn(move || work(&waiting));
            started = started.saturating_add(usize::from(thread.is_ok()));
        }
        (started > 0).then_some(Self(jobs))
    }
}

fn work(waiting: &Mutex<Receiver<Job>>) {
    loop {
        let job = crate::util::sync::lock_unpoisoned(waiting).recv();
        let Ok(Job {
            encoder,
            place,
            done,
        }) = job
        else {
            return;
        };
        // The device's error handler may panic; the frame's thread carries that on.
        let finished = catch_unwind(AssertUnwindSafe(|| encoder.finish()));
        // A frame that was given up no longer waits.
        done.send((place, finished)).ok();
    }
}

/// Encoders of one frame on their way through the pool.
pub(super) struct Batch {
    count: usize,
    done: Sender<(usize, Finished)>,
    results: Receiver<(usize, Finished)>,
    /// Finished on the frame's thread because the pool took no more.
    own: Vec<(usize, wgpu::CommandBuffer)>,
}

impl Default for Batch {
    fn default() -> Self {
        let (done, results) = channel();
        Self {
            count: 0,
            done,
            results,
            own: Vec::new(),
        }
    }
}

impl Batch {
    pub(super) fn add(&mut self, pool: &Pool, encoder: wgpu::CommandEncoder) {
        let place = self.count;
        self.count = self.count.saturating_add(1);
        let job = Job {
            encoder,
            place,
            done: self.done.clone(),
        };
        if let Err(refused) = pool.0.send(job) {
            self.own.push((place, refused.0.encoder.finish()));
        }
    }

    /// Waits for every encoder; their command buffers in the order they were added.
    pub(super) fn finished(self) -> Vec<wgpu::CommandBuffer> {
        let mut buffers = self.own;
        drop(self.done);
        for (place, finished) in self.results {
            match finished {
                Ok(buffer) => buffers.push((place, buffer)),
                Err(panic) => resume_unwind(panic),
            }
        }
        buffers.sort_by_key(|(place, _)| *place);
        buffers.into_iter().map(|(_, buffer)| buffer).collect()
    }
}
