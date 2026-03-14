//! In-memory platform for tests and for running without devices (`batond --fake`).

use super::*;

#[derive(Default, Clone)]
pub struct Fake {
    pub state: Arc<FakeState>,
}

#[derive(Default)]
pub struct FakeState {
    pub injected: Mutex<Vec<Input>>,
    pub clipboard: Mutex<Option<ClipItem>>,
    pub capture: Mutex<Option<(CaptureHandle, mpsc::UnboundedSender<CaptureEvent>)>>,
    pub clip_tx: Mutex<Option<mpsc::UnboundedSender<ClipItem>>>,
}

impl Fake {
    /// Simulate a physical key press/release through the real router.
    pub fn router(&self) -> Option<Router> {
        let guard = self.state.capture.lock().unwrap();
        guard.as_ref().map(|(h, tx)| Router::new(h, tx.clone()))
    }

    /// Simulate the user copying something locally.
    pub fn local_copy(&self, item: ClipItem) {
        *self.state.clipboard.lock().unwrap() = Some(item.clone());
        if let Some(tx) = self.state.clip_tx.lock().unwrap().as_ref() {
            let _ = tx.send(item);
        }
    }

    pub fn injected(&self) -> Vec<Input> {
        self.state.injected.lock().unwrap().clone()
    }

    pub fn clipboard(&self) -> Option<ClipItem> {
        self.state.clipboard.lock().unwrap().clone()
    }
}

struct FakeInjector(Arc<FakeState>);

impl Injector for FakeInjector {
    fn send(&self, ev: Input) {
        self.0.injected.lock().unwrap().push(ev);
    }
}

struct FakeClipboard(Arc<FakeState>);

impl Clipboard for FakeClipboard {
    fn set(&self, item: ClipItem) -> Result<()> {
        *self.0.clipboard.lock().unwrap() = Some(item.clone());
        // Real clipboards report our own writes back as a change; mimic that so loop prevention is exercised.
        if let Some(tx) = self.0.clip_tx.lock().unwrap().as_ref() {
            let _ = tx.send(item);
        }
        Ok(())
    }
}

impl Platform for Fake {
    fn os(&self) -> &'static str {
        "fake"
    }

    fn start_capture(&self, handle: CaptureHandle, _exclude: Vec<String>, tx: mpsc::UnboundedSender<CaptureEvent>) -> Result<()> {
        handle.shared.devices.lock().unwrap().push("Fake Keyboard".into());
        *self.state.capture.lock().unwrap() = Some((handle, tx));
        Ok(())
    }

    fn start_injector(&self) -> Result<Arc<dyn Injector>> {
        Ok(Arc::new(FakeInjector(self.state.clone())))
    }

    fn start_clipboard(&self, _opts: ClipboardOptions, tx: mpsc::UnboundedSender<ClipItem>) -> Result<Arc<dyn Clipboard>> {
        *self.state.clip_tx.lock().unwrap() = Some(tx);
        Ok(Arc::new(FakeClipboard(self.state.clone())))
    }
}
