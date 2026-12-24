use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use wasapi::{DeviceEnumerator, DeviceEventCallbacks, DeviceState};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEndpoint {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSnapshot {
    pub revision: u64,
    pub inputs: Vec<DeviceEndpoint>,
    pub outputs: Vec<DeviceEndpoint>,
    pub stale: bool,
}

pub trait AudioBackend: Send + Sync {
    fn scan(&self) -> Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)>;
    fn subscribe(&self, signal: Box<dyn Fn(bool) + Send + Sync>) -> Result<Box<dyn Send>>;
}

#[derive(Clone, Debug)]
pub struct MonitorConfig {
    pub debounce: Duration,
    pub max_burst_cap: Duration,
    pub bt_followup_delays: Vec<Duration>,
    pub poll_fallback: Duration,
    pub resubscribe_initial_backoff: Duration,
    pub resubscribe_max_backoff: Duration,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(300),
            max_burst_cap: Duration::from_millis(1000),
            bt_followup_delays: vec![Duration::from_millis(750), Duration::from_millis(2000)],
            poll_fallback: Duration::from_millis(5000),
            resubscribe_initial_backoff: Duration::from_millis(5000),
            resubscribe_max_backoff: Duration::from_millis(60000),
        }
    }
}

pub struct WasapiBackend;

struct WasapiRegistration {
    stop_tx: Option<mpsc::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for WasapiRegistration {
    fn drop(&mut self) {
        self.stop_tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl AudioBackend for WasapiBackend {
    fn scan(&self) -> Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)> {
        crate::devices::enumerate_pair()
    }

    fn subscribe(&self, signal: Box<dyn Fn(bool) + Send + Sync>) -> Result<Box<dyn Send>> {
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<()>>(1);
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        let handle = thread::spawn(move || {
            let hr = wasapi::initialize_mta();
            if hr.is_err() {
                let err = hr.ok().map_err(anyhow::Error::from);
                let _ = init_tx.send(err);
                return;
            }
            let _com_guard = MtaGuard(true);

            let setup = (|| -> Result<(DeviceEnumerator, wasapi::DeviceEventRegistration)> {
                let enumerator = DeviceEnumerator::new()?;
                let signal: Arc<dyn Fn(bool) + Send + Sync> = Arc::from(signal);
                let mut callbacks = DeviceEventCallbacks::new();

                let cb = signal.clone();
                callbacks.set_device_added_callback(move |_| cb(true));

                let cb = signal.clone();
                callbacks.set_device_removed_callback(move |_| cb(false));

                let cb = signal.clone();
                callbacks.set_device_state_callback(move |_, state| {
                    cb(matches!(state, DeviceState::Active));
                });

                let cb = signal.clone();
                callbacks.set_default_device_callback(move |_, _, _| cb(false));

                let cb = signal;
                callbacks.set_property_value_callback(move |_, _| cb(false));

                let registration = enumerator.register_notification_callback(callbacks)?;
                Ok((enumerator, registration))
            })();

            match setup {
                Ok((enumerator, registration)) => {
                    let _ = init_tx.send(Ok(()));
                    let _ = stop_rx.recv();
                    drop(registration);
                    drop(enumerator);
                }
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                }
            }
        });

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Box::new(WasapiRegistration {
                stop_tx: Some(stop_tx),
                handle: Some(handle),
            })),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                anyhow::bail!("WASAPI notification thread failed to initialize")
            }
        }
    }
}

struct MtaGuard(bool);

impl Drop for MtaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { wasapi::deinitialize() };
        }
    }
}

struct SignalShared {
    dirty: AtomicBool,
    bt_stage: AtomicBool,
    immediate: AtomicBool,
    shutdown: AtomicBool,
    wake_tx: mpsc::SyncSender<()>,
}

impl SignalShared {
    fn make_signal_fn(shared: &Arc<Self>) -> Box<dyn Fn(bool) + Send + Sync> {
        let shared = Arc::clone(shared);
        Box::new(move |may_be_bt: bool| {
            if shared.shutdown.load(Ordering::Acquire) {
                return;
            }
            shared.dirty.store(true, Ordering::Release);
            if may_be_bt {
                shared.bt_stage.store(true, Ordering::Release);
            }
            let _ = shared.wake_tx.try_send(());
        })
    }
}

struct MonitorState {
    snapshot: DeviceSnapshot,
    last_applied_seq: u64,
}

impl MonitorState {
    fn commit_scan(
        &mut self,
        seq: u64,
        result: Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)>,
        is_initial: bool,
    ) -> Option<DeviceSnapshot> {
        if seq <= self.last_applied_seq {
            return None;
        }
        self.last_applied_seq = seq;

        match result {
            Ok((mut inputs, mut outputs)) => {
                sort_endpoints(&mut inputs);
                sort_endpoints(&mut outputs);
                let changed = is_initial
                    || self.snapshot.stale
                    || self.snapshot.inputs != inputs
                    || self.snapshot.outputs != outputs;
                if !changed {
                    return None;
                }
                self.snapshot = DeviceSnapshot {
                    revision: self.snapshot.revision + 1,
                    inputs,
                    outputs,
                    stale: false,
                };
                Some(self.snapshot.clone())
            }
            Err(_) => {
                let changed = is_initial || !self.snapshot.stale;
                if !changed {
                    return None;
                }
                self.snapshot = DeviceSnapshot {
                    revision: self.snapshot.revision + 1,
                    inputs: self.snapshot.inputs.clone(),
                    outputs: self.snapshot.outputs.clone(),
                    stale: true,
                };
                Some(self.snapshot.clone())
            }
        }
    }
}

fn sort_endpoints(list: &mut [DeviceEndpoint]) {
    list.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
}

pub struct DeviceMonitor {
    shared: Arc<SignalShared>,
    state: Arc<Mutex<MonitorState>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl DeviceMonitor {
    pub fn start(
        backend: Arc<dyn AudioBackend>,
        on_change: Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
    ) -> Self {
        Self::start_with_config(backend, MonitorConfig::default(), on_change)
    }

    pub fn start_with_config(
        backend: Arc<dyn AudioBackend>,
        config: MonitorConfig,
        on_change: Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
    ) -> Self {
        let (wake_tx, wake_rx) = mpsc::sync_channel(1);
        let shared = Arc::new(SignalShared {
            dirty: AtomicBool::new(false),
            bt_stage: AtomicBool::new(false),
            immediate: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            wake_tx,
        });
        let state = Arc::new(Mutex::new(MonitorState {
            snapshot: DeviceSnapshot {
                revision: 0,
                inputs: Vec::new(),
                outputs: Vec::new(),
                stale: false,
            },
            last_applied_seq: 0,
        }));

        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker_shared = Arc::clone(&shared);
        let worker_state = Arc::clone(&state);

        let handle = thread::spawn(move || {
            Self::run_worker(
                backend,
                config,
                on_change,
                worker_shared,
                worker_state,
                wake_rx,
                ready_tx,
            );
        });

        let _ = ready_rx.recv();

        Self {
            shared,
            state,
            worker: Mutex::new(Some(handle)),
        }
    }

    fn run_worker(
        backend: Arc<dyn AudioBackend>,
        config: MonitorConfig,
        on_change: Arc<dyn Fn(&DeviceSnapshot) + Send + Sync>,
        shared: Arc<SignalShared>,
        state: Arc<Mutex<MonitorState>>,
        wake_rx: mpsc::Receiver<()>,
        ready_tx: mpsc::SyncSender<()>,
    ) {
        let hr = wasapi::initialize_mta();
        let _com_guard = MtaGuard(hr.is_ok());

        let mut subscription: Option<Box<dyn Send>> = None;
        let mut poll_deadline: Option<Instant> = None;
        let mut resubscribe_backoff = config.resubscribe_initial_backoff;
        let mut resubscribe_deadline: Option<Instant> = None;

        match backend.subscribe(SignalShared::make_signal_fn(&shared)) {
            Ok(reg) => subscription = Some(reg),
            Err(_) => {
                let now = Instant::now();
                poll_deadline = Some(now + config.poll_fallback);
                resubscribe_deadline = Some(now + resubscribe_backoff);
            }
        }

        let mut next_seq: u64 = 1;
        let initial_res = backend.scan();
        {
            let mut guard = crate::control_lock(&state);
            let _ = guard.commit_scan(next_seq, initial_res, true);
        }
        next_seq += 1;
        let _ = ready_tx.try_send(());

        let mut burst_start: Option<Instant> = None;
        let mut debounce_deadline: Option<Instant> = None;
        let mut pending_bt_origin: Option<Instant> = None;
        let mut bt_followups: VecDeque<Instant> = VecDeque::new();

        loop {
            while wake_rx.try_recv().is_ok() {}
            if shared.shutdown.load(Ordering::Acquire) {
                break;
            }

            let now = Instant::now();
            let mut immediate = shared.immediate.swap(false, Ordering::AcqRel);
            let dirty = shared.dirty.swap(false, Ordering::AcqRel);
            let bt_stage = shared.bt_stage.swap(false, Ordering::AcqRel);

            if bt_stage {
                pending_bt_origin = Some(now);
            }

            if dirty && !immediate {
                let start = *burst_start.get_or_insert(now);
                let capped = start + config.max_burst_cap;
                debounce_deadline = Some((now + config.debounce).min(capped));
            }

            if subscription.is_none()
                && resubscribe_deadline.is_some_and(|deadline| now >= deadline)
            {
                match backend.subscribe(SignalShared::make_signal_fn(&shared)) {
                    Ok(reg) => {
                        subscription = Some(reg);
                        poll_deadline = None;
                        resubscribe_deadline = None;
                        resubscribe_backoff = config.resubscribe_initial_backoff;
                        immediate = true;
                    }
                    Err(_) => {
                        resubscribe_backoff = resubscribe_backoff
                            .saturating_mul(2)
                            .min(config.resubscribe_max_backoff);
                        resubscribe_deadline = Some(now + resubscribe_backoff);
                    }
                }
            }

            let mut should_scan = immediate;
            if debounce_deadline.is_some_and(|deadline| now >= deadline) {
                should_scan = true;
            }
            while bt_followups.front().is_some_and(|deadline| now >= *deadline) {
                bt_followups.pop_front();
                should_scan = true;
            }
            if subscription.is_none() && poll_deadline.is_some_and(|deadline| now >= deadline) {
                poll_deadline = Some(now + config.poll_fallback);
                should_scan = true;
            }

            if should_scan {
                burst_start = None;
                debounce_deadline = None;
                if let Some(origin) = pending_bt_origin.take() {
                    bt_followups.clear();
                    for delay in &config.bt_followup_delays {
                        let target = origin + *delay;
                        if target > now {
                            bt_followups.push_back(target);
                        }
                    }
                }

                let seq = next_seq;
                next_seq += 1;
                let scan_res = backend.scan();

                if shared.shutdown.load(Ordering::Acquire) {
                    break;
                }

                // If a newer notification arrived while this scan was running,
                // discard its potentially stale snapshot and let the follow-up scan settle.
                if shared.dirty.load(Ordering::Acquire) || shared.immediate.load(Ordering::Acquire) {
                    continue;
                }

                let emitted = {
                    let mut guard = crate::control_lock(&state);
                    guard.commit_scan(seq, scan_res, false)
                };
                if let Some(snapshot) = emitted {
                    on_change(&snapshot);
                }
                continue;
            }

            let next_deadline = [
                debounce_deadline,
                bt_followups.front().copied(),
                poll_deadline,
                resubscribe_deadline,
            ]
            .into_iter()
            .flatten()
            .min();

            match next_deadline {
                Some(deadline) => {
                    let timeout = deadline.saturating_duration_since(Instant::now());
                    if !timeout.is_zero() {
                        let _ = wake_rx.recv_timeout(timeout);
                    }
                }
                None => {
                    if wake_rx.recv().is_err() {
                        break;
                    }
                }
            }
        }

        drop(subscription);
    }

    pub fn snapshot(&self) -> DeviceSnapshot {
        crate::control_lock(&self.state).snapshot.clone()
    }

    pub fn reconcile(&self) {
        if self.shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        self.shared.immediate.store(true, Ordering::Release);
        self.shared.dirty.store(true, Ordering::Release);
        let _ = self.shared.wake_tx.try_send(());
    }

    pub fn shutdown(&self) {
        self.shared.shutdown.store(true, Ordering::Release);
        let _ = self.shared.wake_tx.try_send(());
        if let Some(handle) = crate::control_lock(&self.worker).take() {
            let _ = handle.join();
        }
    }

    #[cfg(test)]
    pub(crate) fn commit_scan_for_test(
        &self,
        seq: u64,
        result: Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)>,
    ) -> Option<DeviceSnapshot> {
        crate::control_lock(&self.state).commit_scan(seq, result, false)
    }
}

impl Drop for DeviceMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn ep(id: &str, name: &str, default: bool) -> DeviceEndpoint {
        DeviceEndpoint {
            id: id.to_owned(),
            name: name.to_owned(),
            available: true,
            default,
        }
    }

    fn fast_config() -> MonitorConfig {
        MonitorConfig {
            debounce: Duration::from_millis(20),
            max_burst_cap: Duration::from_millis(60),
            bt_followup_delays: vec![Duration::from_millis(45), Duration::from_millis(90)],
            poll_fallback: Duration::from_millis(25),
            resubscribe_initial_backoff: Duration::from_millis(50),
            resubscribe_max_backoff: Duration::from_millis(200),
        }
    }

    struct MockBackend {
        state: Mutex<Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>), String>>,
        signal: Mutex<Option<Box<dyn Fn(bool) + Send + Sync>>>,
        scan_count: AtomicUsize,
        fail_subscribe: AtomicBool,
        subscribed_active: Arc<AtomicBool>,
        scan_hook: Mutex<Option<Box<dyn Fn(usize) + Send + Sync>>>,
    }

    impl MockBackend {
        fn new(inputs: Vec<DeviceEndpoint>, outputs: Vec<DeviceEndpoint>) -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(Ok((inputs, outputs))),
                signal: Mutex::new(None),
                scan_count: AtomicUsize::new(0),
                fail_subscribe: AtomicBool::new(false),
                subscribed_active: Arc::new(AtomicBool::new(false)),
                scan_hook: Mutex::new(None),
            })
        }

        fn set_devices(&self, inputs: Vec<DeviceEndpoint>, outputs: Vec<DeviceEndpoint>) {
            *self.state.lock().unwrap() = Ok((inputs, outputs));
        }

        fn set_error(&self, msg: &str) {
            *self.state.lock().unwrap() = Err(msg.to_owned());
        }

        fn trigger(&self, bt_stage: bool) {
            if let Some(cb) = self.signal.lock().unwrap().as_ref() {
                cb(bt_stage);
            }
        }
    }

    struct MockReg(Arc<AtomicBool>);
    impl Drop for MockReg {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    impl AudioBackend for MockBackend {
        fn scan(&self) -> Result<(Vec<DeviceEndpoint>, Vec<DeviceEndpoint>)> {
            let n = self.scan_count.fetch_add(1, Ordering::AcqRel) + 1;
            let result = match &*self.state.lock().unwrap() {
                Ok(pair) => Ok(pair.clone()),
                Err(msg) => Err(anyhow::anyhow!("{msg}")),
            };
            let hook = self.scan_hook.lock().unwrap().take();
            if let Some(h) = hook {
                h(n);
            }
            result
        }

        fn subscribe(&self, signal: Box<dyn Fn(bool) + Send + Sync>) -> Result<Box<dyn Send>> {
            if self.fail_subscribe.load(Ordering::Acquire) {
                anyhow::bail!("mock subscribe failure");
            }
            *self.signal.lock().unwrap() = Some(signal);
            self.subscribed_active.store(true, Ordering::Release);
            Ok(Box::new(MockReg(self.subscribed_active.clone())))
        }
    }

    #[test]
    fn preserves_duplicate_friendly_names_with_distinct_ids() {
        let backend = MockBackend::new(
            vec![
                ep("usb-mic-1", "USB Audio Device", true),
                ep("usb-mic-2", "USB Audio Device", false),
            ],
            vec![
                ep("spk-1", "Speakers", true),
                ep("spk-2", "Speakers", false),
            ],
        );
        let monitor = DeviceMonitor::start_with_config(
            backend,
            fast_config(),
            Arc::new(|_| {}),
        );
        let snap = monitor.snapshot();
        assert_eq!(snap.inputs.len(), 2);
        assert_eq!(snap.outputs.len(), 2);
        assert_ne!(snap.inputs[0].id, snap.inputs[1].id);
        assert_eq!(snap.inputs[0].name, "USB Audio Device");
        assert_eq!(snap.inputs[1].name, "USB Audio Device");
    }

    #[test]
    fn coalesces_burst_events_and_suppresses_identical_noop_emissions() {
        let backend = MockBackend::new(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![ep("out-1", "Built-in Speakers", true)],
        );
        let emissions = Arc::new(Mutex::new(Vec::<DeviceSnapshot>::new()));
        let emissions_cb = emissions.clone();
        let _monitor = DeviceMonitor::start_with_config(
            backend.clone(),
            fast_config(),
            Arc::new(move |snap| {
                emissions_cb.lock().unwrap().push(snap.clone());
            }),
        );
        let initial_scans = backend.scan_count.load(Ordering::Acquire);

        // Burst with unchanged state: coalesced and suppressed (0 emissions).
        for _ in 0..8 {
            backend.trigger(false);
        }
        std::thread::sleep(Duration::from_millis(80));
        assert!(emissions.lock().unwrap().is_empty());
        let scans_after_noop = backend.scan_count.load(Ordering::Acquire);
        assert!(scans_after_noop - initial_scans <= 2);

        // Burst with changed state: coalesced into 1 emission.
        backend.set_devices(
            vec![
                ep("mic-1", "Built-in Mic", true),
                ep("mic-2", "USB Mic", false),
            ],
            vec![ep("out-1", "Built-in Speakers", true)],
        );
        for _ in 0..10 {
            backend.trigger(false);
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(90));
        let emitted = emissions.lock().unwrap();
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].inputs.len(), 2);
    }

    #[test]
    fn retries_staged_bluetooth_arrival_and_picks_up_second_endpoint() {
        let backend = MockBackend::new(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![ep("out-1", "Built-in Speakers", true)],
        );
        let (tx, rx) = mpsc::channel::<DeviceSnapshot>();
        let monitor = DeviceMonitor::start_with_config(
            backend.clone(),
            fast_config(),
            Arc::new(move |snap| {
                let _ = tx.send(snap.clone());
            }),
        );

        // Stage 1: BT render arrives first.
        backend.set_devices(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![
                ep("out-1", "Built-in Speakers", true),
                ep("bt-out", "Headset Stereo", false),
            ],
        );
        backend.trigger(true);

        let first = rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(first.outputs.len(), 2);
        assert_eq!(first.inputs.len(), 1);

        // Stage 2: BT HFP mic arrives before first follow-up window expires.
        backend.set_devices(
            vec![
                ep("mic-1", "Built-in Mic", true),
                ep("bt-mic", "Headset Hands-Free", false),
            ],
            vec![
                ep("out-1", "Built-in Speakers", true),
                ep("bt-out", "Headset Stereo", false),
            ],
        );

        let second = rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(second.inputs.len(), 2);
        assert_eq!(monitor.snapshot().inputs.len(), 2);
    }

    #[test]
    fn retains_last_good_cache_with_stale_flag_on_scan_error_and_clears_on_recovery() {
        let backend = MockBackend::new(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![ep("out-1", "Speakers", true)],
        );
        let emissions = Arc::new(Mutex::new(Vec::<DeviceSnapshot>::new()));
        let emissions_cb = emissions.clone();
        let monitor = DeviceMonitor::start_with_config(
            backend.clone(),
            fast_config(),
            Arc::new(move |snap| {
                emissions_cb.lock().unwrap().push(snap.clone());
            }),
        );
        let base_rev = monitor.snapshot().revision;

        backend.set_error("COM unavailable");
        monitor.reconcile();
        std::thread::sleep(Duration::from_millis(60));
        let stale_snap = monitor.snapshot();
        assert!(stale_snap.stale);
        assert_eq!(stale_snap.inputs.len(), 1);
        assert_eq!(stale_snap.outputs.len(), 1);
        assert!(stale_snap.revision > base_rev);

        // Repeated error must not emit duplicate stale snapshots.
        monitor.reconcile();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(emissions.lock().unwrap().len(), 1);

        // Recovery clears stale flag and emits even when devices match cache.
        backend.set_devices(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![ep("out-1", "Speakers", true)],
        );
        monitor.reconcile();
        std::thread::sleep(Duration::from_millis(60));
        let recovered = monitor.snapshot();
        assert!(!recovered.stale);
        assert!(recovered.revision > stale_snap.revision);
        assert_eq!(emissions.lock().unwrap().len(), 2);
    }

    #[test]
    fn falls_back_to_polling_when_notification_subscription_fails() {
        let backend = MockBackend::new(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![ep("out-1", "Speakers", true)],
        );
        backend.fail_subscribe.store(true, Ordering::Release);
        let (tx, rx) = mpsc::channel::<DeviceSnapshot>();
        let monitor = DeviceMonitor::start_with_config(
            backend.clone(),
            fast_config(),
            Arc::new(move |snap| {
                let _ = tx.send(snap.clone());
            }),
        );

        backend.set_devices(
            vec![
                ep("mic-1", "Built-in Mic", true),
                ep("mic-2", "Polled USB Mic", false),
            ],
            vec![ep("out-1", "Speakers", true)],
        );

        let polled = rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(polled.inputs.len(), 2);
        assert_eq!(monitor.snapshot().inputs[1].id, "mic-2");
    }

    #[test]
    fn ignores_late_out_of_order_scan_and_shuts_down_cleanly() {
        let backend = MockBackend::new(
            vec![ep("mic-1", "Initial Mic", true)],
            vec![ep("out-1", "Speakers", true)],
        );
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let monitor = DeviceMonitor::start_with_config(
            backend.clone(),
            fast_config(),
            Arc::new(|_| {}),
        );

        // Next scan (scan #2) pauses mid-flight while a newer notification arrives.
        let release_rx_clone = release_rx.clone();
        *backend.scan_hook.lock().unwrap() = Some(Box::new(move |_| {
            let _ = entered_tx.send(());
            let _ = release_rx_clone
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(2));
        }));

        backend.trigger(false);
        entered_rx.recv_timeout(Duration::from_millis(300)).unwrap();

        // While scan #2 is still running with old state, update devices and fire a newer event.
        backend.set_devices(
            vec![ep("mic-2", "Newer Mic", true)],
            vec![ep("out-1", "Speakers", true)],
        );
        backend.trigger(false);
        let _ = release_tx.send(());

        std::thread::sleep(Duration::from_millis(80));
        let snap = monitor.snapshot();
        assert_eq!(snap.inputs.len(), 1);
        assert_eq!(snap.inputs[0].id, "mic-2");

        // Direct out-of-order sequence check: older seq cannot overwrite newer state.
        assert!(monitor
            .commit_scan_for_test(
                1,
                Ok((vec![ep("mic-old", "Stale Mic", true)], vec![]))
            )
            .is_none());
        assert_eq!(monitor.snapshot().inputs[0].id, "mic-2");

        // Shutdown joins cleanly and drops the subscription registration.
        assert!(backend.subscribed_active.load(Ordering::Acquire));
        monitor.shutdown();
        assert!(!backend.subscribed_active.load(Ordering::Acquire));
        monitor.reconcile();
    }

    #[test]
    fn resubscribe_recovery_runs_catchup_scan_without_dangling_immediate() {
        let backend = MockBackend::new(
            vec![ep("mic-1", "Built-in Mic", true)],
            vec![ep("out-1", "Speakers", true)],
        );
        backend.fail_subscribe.store(true, Ordering::Release);

        // Install hook before start: scan #1 is initial startup; we arm scan #2 (first poll)
        // to enable subscribe and publish mic-2 before the 50ms resubscribe deadline fires.
        let backend_hook = backend.clone();
        *backend.scan_hook.lock().unwrap() = Some(Box::new(move |n| {
            assert_eq!(n, 1);
            let backend_poll = backend_hook.clone();
            *backend_hook.scan_hook.lock().unwrap() = Some(Box::new(move |poll_n| {
                assert_eq!(poll_n, 2);
                backend_poll.set_devices(
                    vec![
                        ep("mic-1", "Built-in Mic", true),
                        ep("mic-2", "Catchup USB Mic", false),
                    ],
                    vec![ep("out-1", "Speakers", true)],
                );
                backend_poll.fail_subscribe.store(false, Ordering::Release);
            }));
        }));

        let mut cfg = fast_config();
        cfg.poll_fallback = Duration::from_millis(30);
        cfg.resubscribe_initial_backoff = Duration::from_millis(50);

        let (tx, rx) = mpsc::channel::<DeviceSnapshot>();
        let monitor = DeviceMonitor::start_with_config(
            backend.clone(),
            cfg,
            Arc::new(move |snap| {
                let _ = tx.send(snap.clone());
            }),
        );

        // Resubscribe at ~50ms must immediately run a catch-up scan and emit mic-2.
        let catchup = rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(catchup.inputs.len(), 2);
        assert_eq!(monitor.snapshot().inputs[1].id, "mic-2");
        assert!(backend.subscribed_active.load(Ordering::Acquire));

        // Verify shared.immediate was not left dangling: a BT staged event after recovery
        // still picks up its follow-up endpoint cleanly.
        backend.set_devices(
            vec![
                ep("mic-1", "Built-in Mic", true),
                ep("mic-2", "Catchup USB Mic", false),
            ],
            vec![
                ep("out-1", "Speakers", true),
                ep("bt-out", "Headset Stereo", false),
            ],
        );
        backend.trigger(true);
        let stage1 = rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(stage1.outputs.len(), 2);

        backend.set_devices(
            vec![
                ep("mic-1", "Built-in Mic", true),
                ep("mic-2", "Catchup USB Mic", false),
                ep("bt-mic", "Headset Hands-Free", false),
            ],
            vec![
                ep("out-1", "Speakers", true),
                ep("bt-out", "Headset Stereo", false),
            ],
        );
        let stage2 = rx.recv_timeout(Duration::from_millis(300)).unwrap();
        assert_eq!(stage2.inputs.len(), 3);
    }
}
