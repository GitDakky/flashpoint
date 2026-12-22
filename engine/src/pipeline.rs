//! A single owner polls both stages. No detached tasks or cancellable handoff sends.
use super::*;
use futures_util::{future::BoxFuture, stream::FuturesUnordered};

pub(super) struct Window {
    cap: usize,
    width: usize,
    successes: usize,
    adaptive: bool,
}
impl Window {
    pub(super) fn new(cap: usize, adaptive: bool) -> Self {
        Self {
            cap,
            width: if adaptive { 1 } else { cap },
            successes: 0,
            adaptive,
        }
    }
    pub(super) fn limit(&self) -> usize {
        self.width
    }
    pub(super) fn observe(&mut self, elapsed: Duration, failed: bool) {
        if !self.adaptive {
            return;
        }
        if failed || elapsed >= Duration::from_secs(2) {
            self.width = (self.width / 2).max(1);
            self.successes = 0;
        } else {
            self.successes += 1;
            if self.successes == self.width {
                self.width = (self.width + 1).min(self.cap);
                self.successes = 0;
            }
        }
    }
}

pub(super) struct Control {
    window: Window,
    starts: Option<usize>,
    pressure: Pressure,
}
impl Control {
    pub(super) fn new(cap: usize, starts: Option<usize>, adaptive: bool) -> Self {
        Self {
            window: Window::new(cap, adaptive),
            starts,
            pressure: Pressure::default(),
        }
    }
}

type Jobs<'a> = FuturesUnordered<BoxFuture<'a, (Instant, Result<String>)>>;
pub(super) struct Pipeline<'a> {
    daemon: &'a Daemon,
    scope: &'a str,
    control: &'a mut Control,
    creating: Jobs<'a>,
    queue: VecDeque<(Instant, String)>,
    starting: Jobs<'a>,
}
impl<'a> Pipeline<'a> {
    pub(super) fn new(daemon: &'a Daemon, scope: &'a str, control: &'a mut Control) -> Self {
        Self {
            daemon,
            scope,
            control,
            creating: Jobs::new(),
            queue: VecDeque::new(),
            starting: Jobs::new(),
        }
    }
    pub(super) fn len(&self) -> usize {
        self.creating.len() + self.queue.len() + self.starting.len()
    }
    pub(super) fn retry(&self) -> Option<Duration> {
        self.control
            .pressure
            .retry
            .map(|t| t.saturating_duration_since(Instant::now()))
    }
    pub(super) fn admit(&mut self, needed: usize) {
        let now = Instant::now();
        self.control.pressure.retry = self.control.pressure.retry.filter(|t| *t > now);
        let c = &self.control;
        let cap = c.window.cap;
        let start_limit = c.pressure.limit(c.starts.unwrap_or(cap), now);
        let d = self.daemon;
        while self.starting.len() < start_limit {
            let Some((begin, cid)) = self.queue.pop_front() else {
                break;
            };
            self.starting.push(Box::pin(async move {
                let result = match d.start(&cid).await {
                    Ok(()) => Ok(cid),
                    Err(e) => {
                        dispose(d, &cid).await;
                        Err(e)
                    }
                };
                (begin, result)
            }));
        }
        // Reserve a handoff slot before create. During pressure even split mode
        // shares a single total budget, rather than one request per stage.
        let total = if c.starts.is_some() {
            cap + start_limit
        } else {
            cap
        };
        let limit = needed.min(c.pressure.limit(total, now));
        while self.len() < limit
            && self.creating.len() < c.window.limit()
            && self.creating.len() + self.queue.len() < cap
        {
            let scope = self.scope;
            self.creating.push(Box::pin(async move {
                let begin = Instant::now();
                let slot = Uuid::new_v4().to_string();
                let result = d
                    .create(
                        vec!["/bin/sleep".into(), "infinity".into()],
                        &slot,
                        Some(scope),
                        false,
                    )
                    .await;
                (begin, result)
            }));
        }
    }
    // Only a start acknowledgement can enter idle stock. Both stream reads
    // are cancellation safe when the caller races a resize or shutdown.
    pub(super) async fn next(&mut self) -> Result<Option<String>> {
        tokio::select! {
            Some((begin, result)) = self.creating.next(), if !self.creating.is_empty() => {
                let elapsed = begin.elapsed();
                self.control.window.observe(elapsed, result.is_err());
                self.control.pressure.observe(Instant::now(), elapsed, result.is_err());
                self.queue.push_back((begin, result?));
                Ok(None)
            }
            Some((begin, result)) = self.starting.next(), if !self.starting.is_empty() => {
                self.control.pressure.observe(Instant::now(), begin.elapsed(), result.is_err());
                result.map(Some)
            }
            else => std::future::pending().await,
        }
    }
    pub(super) async fn abort(mut self) {
        // Never cancel a request that might have created a container. Drain
        // successes by immutable ID, without starting the remaining queue.
        while !self.creating.is_empty() || !self.starting.is_empty() {
            match self.next().await {
                Ok(Some(cid)) => self.queue.push_back((Instant::now(), cid)),
                Ok(None) => (),
                Err(e) => eprintln!("warm drain: {e:#}"),
            }
        }
        drain(
            self.daemon,
            self.queue.into_iter().map(|(_, id)| id).collect(),
            self.control.window.cap,
        )
        .await;
    }
}
