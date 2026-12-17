use super::{Event, device};
use hidapi::{HidApi, HidDevice};
use std::{
    ffi::CStr,
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

const VENDOR: u16 = 0x1941;
const PRODUCT: u16 = 0x8021;
const RETRY: Duration = Duration::from_secs(1);

// HIDAPI can list a single path once per top-level HID collection.
fn unique_path<'a>(mut paths: impl Iterator<Item = &'a CStr>) -> Result<Option<&'a CStr>, String> {
    let Some(first) = paths.next() else {
        return Ok(None);
    };
    if first.to_bytes().is_empty() {
        return Err("Missing HID device path".into());
    }
    if paths.any(|path| path != first) {
        return Err("Multiple matching devices. Connect one at a time.".into());
    }
    Ok(Some(first))
}

fn open(api: &mut HidApi) -> Result<Option<HidDevice>, String> {
    api.reset_devices().map_err(|e| e.to_string())?;
    api.add_devices(VENDOR, PRODUCT)
        .map_err(|e| e.to_string())?;
    let paths = api
        .device_list()
        .filter(|d| d.vendor_id() == VENDOR && d.product_id() == PRODUCT)
        .map(|d| d.path());
    let Some(path) = unique_path(paths)? else {
        return Ok(None);
    };
    let handle = api
        .open_path(path)
        .map_err(|e| format!("Cannot open USB device: {e}"))?;
    let info = handle.get_device_info().map_err(|e| e.to_string())?;
    if (info.vendor_id(), info.product_id()) != (VENDOR, PRODUCT) {
        return Err("Device changed during discovery".into());
    }
    Ok(Some(handle))
}

pub(crate) struct Monitor {
    shutdown: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    pub(crate) fn start() -> std::io::Result<(Self, async_channel::Receiver<Event>)> {
        let (shutdown, quit) = mpsc::channel();
        let (events, rx) = async_channel::unbounded();
        let thread = thread::Builder::new()
            .name("usb-hid".into())
            .spawn(move || watch(events, quit))?;
        Ok((
            Self {
                shutdown,
                thread: Some(thread),
            },
            rx,
        ))
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.shutdown.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch(events: async_channel::Sender<Event>, quit: mpsc::Receiver<()>) {
    let mut api = None;
    let mut previous = None;
    loop {
        let found = match api.as_mut() {
            Some(api) => open(api),
            None => HidApi::new()
                .map_err(|e| e.to_string())
                .and_then(|ctx| open(api.insert(ctx))),
        };
        let error = match found {
            Ok(Some(handle)) => {
                previous = None;
                match device::serve(&handle, &events, &quit) {
                    Ok(()) => return, // UI shutdown
                    Err(error) => Some(error),
                }
            }
            Ok(None) => None,
            Err(error) => Some(error),
        };
        // Report a change once, even if the same access error persists.
        if previous.as_ref() != Some(&error) {
            previous = Some(error.clone());
            let event = error.map_or(Event::Disconnected, Event::Error);
            if events.try_send(event).is_err() {
                return;
            }
        }
        if !matches!(
            quit.recv_timeout(RETRY),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::unique_path;

    #[test]
    fn discovery_accepts_multiple_collections_for_one_device() {
        assert_eq!(unique_path([].into_iter()), Ok(None));
        assert_eq!(unique_path([c"a"].into_iter()), Ok(Some(c"a")));
        assert_eq!(unique_path([c"a", c"a"].into_iter()), Ok(Some(c"a")));
    }

    #[test]
    fn discovery_rejects_missing_or_ambiguous_paths() {
        assert!(unique_path([c""].into_iter()).is_err());
        assert!(unique_path([c"a", c"a", c"b"].into_iter()).is_err());
    }
}
