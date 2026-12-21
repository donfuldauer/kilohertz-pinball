//! Targeted HID discovery and ownership. Only a checked bank can reach the
//! private native writer.

use super::{Binding, RelayBank, Transport, mapper::source_index, relay::validate};
use crate::dof::ResolvedDofMap;
use sdl3::sys::{ffi::c_wchar_t, hidapi as hid, hints, joystick};
use std::ffi::{CStr, CString};
use std::io;
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard};

const VENDOR: u16 = 0x16c0;
const PRODUCT: u16 = 0x05df;
const MANUFACTURER: &str = "www.dcttech.com";

/// Identify supported USB relay modules by exact descriptor values. The
/// numeric IDs alone are shared by unrelated devices.
pub fn relay_channels(vendor: u16, product: u16, manufacturer: &str, name: &str) -> Option<u8> {
    if (vendor, product, manufacturer) != (VENDOR, PRODUCT, MANUFACTURER) {
        return None;
    }
    match name {
        "USBRelay1" => Some(1),
        "USBRelay2" => Some(2),
        "USBRelay4" => Some(4),
        "USBRelay8" => Some(8),
        _ => None,
    }
}

/// Connect on the output worker after SDL startup. Drop the bank on that
/// worker before SDL teardown. Disabled, unconfigured or absent devices
/// return `Ok(None)`. Invalid mappings and ambiguous matches fail closed.
///
/// Only an explicit, trusted cabinet setting may supply `enabled` and
/// `bindings`. The table supplies only the logical map.
pub fn connect(
    enabled: bool,
    map: Option<&ResolvedDofMap>,
    bindings: &[Binding],
) -> io::Result<Option<RelayBank<impl Transport + use<>>>> {
    connect_with(enabled, map, bindings, Search::begin)
}

#[derive(PartialEq, Eq)]
struct Identity {
    path: CString,
    channels: u8,
}

trait Discovery {
    type Device: Device;
    fn find(&self) -> io::Result<Option<Identity>>;
    fn open(self, path: &CStr) -> io::Result<(Self::Device, Option<Identity>)>;
}

trait Device {
    fn send(&mut self, report: &[u8; 9]) -> i32;
}

struct Writer<D>(D);

impl<D: Device> Transport for Writer<D> {
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
        match self.0.send(report) {
            9 => Ok(()),
            ..0 => Err(io::Error::other("relay HID write failed")),
            _ => Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "incomplete relay HID write",
            )),
        }
    }
}

fn connect_with<D: Discovery>(
    enabled: bool,
    map: Option<&ResolvedDofMap>,
    bindings: &[Binding],
    begin: impl FnOnce() -> io::Result<D>,
) -> io::Result<Option<RelayBank<Writer<D::Device>>>> {
    let Some(map) = map.filter(|_| enabled && !bindings.is_empty()) else {
        return Ok(None);
    };
    validate(8, bindings)?;
    for binding in bindings {
        let mut matches = map.entries.iter().filter(|entry| {
            (entry.element_type, entry.number) == (binding.element_type, binding.number)
        });
        if matches
            .next()
            .is_none_or(|entry| source_index(entry.source.telemetry_kind(), entry.id).is_none())
            || matches.next().is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relay binding needs exactly one valid mapped source",
            ));
        }
    }

    let search = begin()?;
    let Some(identity) = search.find()? else {
        return Ok(None);
    };
    validate(identity.channels, bindings)?;
    let (device, opened) = search.open(&identity.path)?;
    if opened.as_ref() != Some(&identity) {
        return Err(io::Error::other("relay identity changed during open"));
    }
    RelayBank::new(Writer(device), identity.channels, bindings).map(Some)
}

// The two accepted strings are ASCII with fixed lengths. Reject short,
// oversized and non-ASCII values without scanning beyond a terminator.
unsafe fn ascii<const N: usize>(wide: *const c_wchar_t) -> Option<[u8; N]> {
    if wide.is_null() {
        return None;
    }
    let mut bytes = [0; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        // SAFETY: the caller supplies a live, NUL-terminated SDL string.
        // Every preceding code unit was nonzero.
        let unit = unsafe { *wide.add(index) };
        *byte = u8::try_from(unit).ok()?;
        if *byte == 0 || !byte.is_ascii() {
            return None;
        }
    }
    // SAFETY: all N code units were nonzero, so one more is readable.
    (unsafe { *wide.add(N) } == 0).then_some(bytes)
}

unsafe fn identity(info: *const hid::SDL_hid_device_info) -> Option<Identity> {
    // SAFETY: the caller keeps the enumeration or opened device alive.
    let info = unsafe { info.as_ref() }?;
    if info.bus_type != hid::SDL_HID_API_BUS_USB || info.path.is_null() {
        return None;
    }
    // SAFETY: non-null SDL path and descriptors are NUL-terminated and
    // borrowed only here. ascii checks for null descriptors itself.
    let (path, manufacturer, name) = unsafe {
        (
            CStr::from_ptr(info.path),
            ascii::<{ MANUFACTURER.len() }>(info.manufacturer_string)?,
            ascii::<9>(info.product_string)?,
        )
    };
    if path.is_empty() {
        return None;
    }
    let channels = relay_channels(
        info.vendor_id,
        info.product_id,
        std::str::from_utf8(&manufacturer).ok()?,
        std::str::from_utf8(&name).ok()?,
    )?;
    Some(Identity {
        path: path.to_owned(),
        channels,
    })
}

unsafe fn select(mut node: *const hid::SDL_hid_device_info) -> io::Result<Option<Identity>> {
    let mut found = None;
    while !node.is_null() {
        // SAFETY: the caller owns the live SDL list for this entire traversal.
        if let Some(device) = unsafe { identity(node) }
            && found.replace(device).is_some()
        {
            return Err(io::Error::other("multiple matching HID relays"));
        }
        // SAFETY: node is a non-null member of that same list.
        node = unsafe { (*node).next };
    }
    Ok(found)
}

// Permit only one process-local owner. A second bank could otherwise
// defeat the first one's lockout. The guard also keeps ownership !Send.
struct Session {
    _owner: MutexGuard<'static, ()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: one matching successful init, with the device closed first.
        unsafe { hid::SDL_hid_exit() };
    }
}

struct Search {
    filter: Filter<JoystickLock>,
    session: Session,
}

impl Search {
    fn begin() -> io::Result<Self> {
        static OWNER: Mutex<()> = Mutex::new(());
        let guard = OWNER
            .try_lock()
            .map_err(|_| io::Error::other("relay worker busy"))?;
        // SAFETY: single worker, balanced by Session on all success paths.
        if unsafe { hid::SDL_hid_init() } < 0 {
            return Err(io::Error::other("HID initialization failed"));
        }
        let session = Session { _owner: guard };
        Ok(Self {
            filter: Filter::begin(JoystickLock::acquire())?,
            session,
        })
    }
}

// SDL defaults to game controllers only, even for an exact VID/PID query.
// Exclude concurrent joystick discovery while changing that process-wide
// hint. Restore the previous hint before any write, including startup OFF.
trait ControllerHint {
    fn controllers_only(&self) -> bool;
    fn get(&self) -> Option<CString>;
    fn set(&mut self, value: Option<&CStr>) -> bool;
}

struct Filter<H: ControllerHint> {
    hint: H,
    previous: Option<CString>,
    changed: bool,
}

impl<H: ControllerHint> Filter<H> {
    fn begin(mut hint: H) -> io::Result<Self> {
        let previous = hint.get();
        let changed = hint.controllers_only();
        // Respect higher-priority overrides instead of forcing enumeration.
        if changed && !hint.set(Some(c"0")) {
            return Err(io::Error::other(
                "SDL restricts HID enumeration to controllers",
            ));
        }
        Ok(Self {
            hint,
            previous,
            changed,
        })
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.changed {
            if !self.hint.set(self.previous.as_deref()) {
                return Err(io::Error::other("could not restore SDL HID filter"));
            }
            self.changed = false;
        }
        Ok(())
    }
}

impl<H: ControllerHint> Drop for Filter<H> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

struct JoystickLock;

impl JoystickLock {
    fn acquire() -> Self {
        // SAFETY: SDL permits locking from any thread. Search and the lock
        // it owns stay on a single worker for their entire lifetime.
        unsafe { joystick::SDL_LockJoysticks() };
        Self
    }
}

impl ControllerHint for JoystickLock {
    fn controllers_only(&self) -> bool {
        // SAFETY: the hint key is a static NUL-terminated string.
        unsafe {
            hints::SDL_GetHintBoolean(hints::SDL_HINT_HIDAPI_ENUMERATE_ONLY_CONTROLLERS, true)
        }
    }

    fn get(&self) -> Option<CString> {
        // SAFETY: copy the borrowed C string before changing the hint.
        unsafe {
            let value = hints::SDL_GetHint(hints::SDL_HINT_HIDAPI_ENUMERATE_ONLY_CONTROLLERS);
            (!value.is_null()).then(|| CStr::from_ptr(value).to_owned())
        }
    }

    fn set(&mut self, value: Option<&CStr>) -> bool {
        let key = hints::SDL_HINT_HIDAPI_ENUMERATE_ONLY_CONTROLLERS;
        // SAFETY: key and any supplied value are live C strings.
        unsafe {
            match value {
                Some(value) => hints::SDL_SetHint(key, value.as_ptr()),
                None => hints::SDL_ResetHint(key),
            }
        }
    }
}

impl Drop for JoystickLock {
    fn drop(&mut self) {
        // SAFETY: paired with this worker's lock in acquire.
        unsafe { joystick::SDL_UnlockJoysticks() };
    }
}

struct Enumeration(*mut hid::SDL_hid_device_info);

impl Drop for Enumeration {
    fn drop(&mut self) {
        // SAFETY: release the entire SDL list exactly once, including on error.
        unsafe { hid::SDL_hid_free_enumeration(self.0) };
    }
}

impl Discovery for Search {
    type Device = Output;

    fn find(&self) -> io::Result<Option<Identity>> {
        // SAFETY: the HID session is active. Enumeration owns the returned
        // list, which remains alive until select has copied the chosen path.
        let list = Enumeration(unsafe { hid::SDL_hid_enumerate(VENDOR, PRODUCT) });
        unsafe { select(list.0) }
    }

    fn open(mut self, path: &CStr) -> io::Result<(Output, Option<Identity>)> {
        // SAFETY: the filtered enumeration supplied this live C string.
        let handle = NonNull::new(unsafe { hid::SDL_hid_open_path(path.as_ptr()) })
            .ok_or_else(|| io::Error::other("could not open HID relay"))?;
        let output = Output {
            handle,
            _session: self.session,
        };
        // SAFETY: SDL owns this descriptor until close. Copy while open.
        let opened = unsafe { identity(hid::SDL_hid_get_device_info(handle.as_ptr())) };
        self.filter.restore()?;
        Ok((output, opened))
    }
}

struct Output {
    handle: NonNull<hid::SDL_hid_device>,
    _session: Session,
}

impl Device for Output {
    fn send(&mut self, report: &[u8; 9]) -> i32 {
        // SAFETY: exclusive live handle and a complete report, including
        // the unnumbered report ID, valid for the synchronous call.
        unsafe { hid::SDL_hid_write(self.handle.as_ptr(), report.as_ptr(), report.len()) }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: unique handle from open_path. Session drops after close.
        unsafe { hid::SDL_hid_close(self.handle.as_ptr()) };
    }
}

#[cfg(test)]
mod tests;
