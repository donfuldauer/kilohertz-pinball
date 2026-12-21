use super::*;
use crate::dof::DofSourceKind::{Coil, Lamp};
use crate::feedback::{HARDWARE_STATUS, Update, tests::map};
use pin_core::schema::table::DofElementType::{L, S};
use std::{cell::RefCell, ptr, time::Duration};

#[test]
fn exact_descriptors_only_and_unverified_status() {
    assert_eq!(HARDWARE_STATUS, "unverified on hardware");
    for count in [1, 2, 4, 8] {
        let product = format!("USBRelay{count}");
        assert_eq!(
            relay_channels(0x16c0, 0x05df, "www.dcttech.com", &product),
            Some(count)
        );
        for (vendor, product_id, maker) in [
            (0, PRODUCT, MANUFACTURER),
            (VENDOR, 0, MANUFACTURER),
            (VENDOR, PRODUCT, "www.dcttech.com "),
            (VENDOR, PRODUCT, "WWW.dcttech.com"),
            (VENDOR, PRODUCT, ""),
        ] {
            assert!(relay_channels(vendor, product_id, maker, &product).is_none());
        }
    }
    for name in [
        "USBRelay",
        "USBRelay0",
        "USBRelay3",
        "USBRelay01",
        "USBRelay8 ",
        "USBRelay2\0",
        "usbrelay4",
    ] {
        assert!(relay_channels(VENDOR, PRODUCT, MANUFACTURER, name).is_none());
    }
}

fn wide(text: &str) -> Vec<c_wchar_t> {
    text.bytes().chain([0]).map(c_wchar_t::from).collect()
}

#[test]
fn enumeration_requires_usb_nonempty_path_and_exact_wide_identity() {
    let mut maker = wide(MANUFACTURER);
    let mut product = wide("USBRelay2");
    let mut descriptor = hid::SDL_hid_device_info {
        path: c"port".as_ptr().cast_mut(),
        bus_type: hid::SDL_HID_API_BUS_USB,
        vendor_id: VENDOR,
        product_id: PRODUCT,
        manufacturer_string: maker.as_mut_ptr(),
        product_string: product.as_mut_ptr(),
        ..Default::default()
    };
    let check = |info: &hid::SDL_hid_device_info| {
        // SAFETY: test-owned descriptor strings are live and terminated.
        unsafe { identity(info) }.map(|device| device.channels)
    };
    assert_eq!(check(&descriptor), Some(2));
    // SAFETY: select and identity explicitly permit a null head.
    assert!(unsafe { select(ptr::null()) }.unwrap().is_none());
    assert!(unsafe { identity(ptr::null()) }.is_none());
    let mut second = hid::SDL_hid_device_info {
        path: c"other port".as_ptr().cast_mut(),
        ..descriptor
    };
    descriptor.next = &mut second;
    // SAFETY: both stack nodes and all C strings live through this call.
    assert!(unsafe { select(&descriptor) }.is_err());
    descriptor.next = ptr::null_mut();
    descriptor.vendor_id = 0;
    assert_eq!(check(&descriptor), None);
    descriptor.vendor_id = VENDOR;
    descriptor.bus_type = hid::SDL_HID_API_BUS_BLUETOOTH;
    assert_eq!(check(&descriptor), None);
    descriptor.bus_type = hid::SDL_HID_API_BUS_USB;
    descriptor.path = ptr::null_mut();
    assert_eq!(check(&descriptor), None);
    descriptor.path = c"".as_ptr().cast_mut();
    assert_eq!(check(&descriptor), None);
    descriptor.path = c"port".as_ptr().cast_mut();
    descriptor.manufacturer_string = ptr::null_mut();
    assert_eq!(check(&descriptor), None);
    descriptor.manufacturer_string = maker.as_mut_ptr();
    descriptor.product_string = ptr::null_mut();
    assert_eq!(check(&descriptor), None);
    for name in ["", "USBRelay2extra", "USBRelay3"] {
        let mut bad = wide(name);
        descriptor.product_string = bad.as_mut_ptr();
        assert_eq!(check(&descriptor), None);
    }
    product[0] = 0x155;
    descriptor.product_string = product.as_mut_ptr();
    assert_eq!(check(&descriptor), None);
}

const BINDING: Binding = Binding {
    element_type: S,
    number: 3,
    channel: 2,
};

#[test]
fn disabled_unconfigured_ambiguous_or_invalid_settings_never_discover() {
    let valid = map(&[(Coil, 7, S, 3)]);
    assert!(connect(false, Some(&valid), &[BINDING]).unwrap().is_none());
    assert!(connect(true, None, &[BINDING]).unwrap().is_none());
    assert!(connect(true, Some(&valid), &[]).unwrap().is_none());

    let never = || -> io::Result<Fake<'static>> { panic!("unnecessary discovery") };
    for invalid in [
        map(&[]),
        map(&[(Lamp, 2, L, 3)]),
        map(&[(Coil, 256, S, 3)]),
        map(&[(Lamp, 2, S, 3), (Coil, 7, S, 3)]),
    ] {
        assert!(connect_with(true, Some(&invalid), &[BINDING], never).is_err());
    }
    assert!(connect_with(true, Some(&valid), &[BINDING, BINDING], never).is_err());
}

#[derive(Default)]
struct Trace {
    opened: bool,
    reports: Vec<[u8; 9]>,
    fail_on: Option<(usize, i32)>,
}

struct Fake<'a> {
    trace: &'a RefCell<Trace>,
    listed: io::Result<Option<Identity>>,
    opened: io::Result<Option<Identity>>,
}

impl Device for &RefCell<Trace> {
    fn send(&mut self, report: &[u8; 9]) -> i32 {
        let mut trace = self.borrow_mut();
        trace.reports.push(*report);
        match trace.fail_on {
            Some((index, status)) if index == trace.reports.len() => status,
            _ => 9,
        }
    }
}

impl<'a> Discovery for Fake<'a> {
    type Device = &'a RefCell<Trace>;

    fn find(&self) -> io::Result<Option<Identity>> {
        match &self.listed {
            Ok(found) => Ok(found.as_ref().map(|id| Identity {
                path: id.path.clone(),
                channels: id.channels,
            })),
            Err(_) => Err(io::Error::other("ambiguous selection")),
        }
    }

    fn open(self, path: &CStr) -> io::Result<(Self::Device, Option<Identity>)> {
        assert_eq!(path, c"port");
        self.trace.borrow_mut().opened = true;
        Ok((self.trace, self.opened?))
    }
}

fn relay(path: &CStr, channels: u8) -> Identity {
    Identity {
        path: path.to_owned(),
        channels,
    }
}

#[test]
fn no_device_ambiguous_selection_and_overcapacity_never_open() {
    let table = map(&[(Coil, 7, S, 3)]);
    for listed in [
        Ok(None),
        Err(io::Error::other("multiple")),
        Ok(Some(relay(c"port", 1))),
    ] {
        let trace = RefCell::new(Trace::default());
        let absent = matches!(listed, Ok(None));
        let result = connect_with(true, Some(&table), &[BINDING], || {
            Ok(Fake {
                trace: &trace,
                listed,
                opened: Ok(None),
            })
        });
        if absent {
            assert!(result.unwrap().is_none());
        } else {
            assert!(result.is_err());
        }
        assert!(!trace.borrow().opened);
        assert!(trace.borrow().reports.is_empty());
    }
}

#[test]
fn permission_denied_null_or_changed_open_identity_never_write() {
    let table = map(&[(Coil, 7, S, 3)]);
    for opened in [
        Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        Ok(None),
        Ok(Some(relay(c"port", 8))),
        Ok(Some(relay(c"different", 2))),
    ] {
        let trace = RefCell::new(Trace::default());
        assert!(
            connect_with(true, Some(&table), &[BINDING], || Ok(Fake {
                trace: &trace,
                listed: Ok(Some(relay(c"port", 2))),
                opened,
            }))
            .is_err()
        );
        assert!(trace.borrow().opened);
        assert!(trace.borrow().reports.is_empty());
    }
}

#[test]
fn checked_writer_accepts_full_reports_and_latches_short_or_failed_writes() {
    let table = map(&[(Coil, 7, S, 3), (Coil, 7, L, 3)]);
    for status in [9, 8, 0, -1] {
        let trace = RefCell::new(Trace {
            fail_on: Some((2, status)),
            ..Default::default()
        });
        let mut bank = connect_with(true, Some(&table), &[BINDING], || {
            Ok(Fake {
                trace: &trace,
                listed: Ok(Some(relay(c"port", 2))),
                opened: Ok(Some(relay(c"port", 2))),
            })
        })
        .unwrap()
        .unwrap();
        let trigger = Update {
            element_type: S,
            number: 3,
            value: 1,
        };
        assert_eq!(bank.apply(trigger, Duration::ZERO).is_ok(), status == 9);
        if status != 9 {
            assert!(bank.apply(trigger, Duration::from_secs(1)).is_err());
        }
        drop(bank);
        let off = [0, 0xfd, 2, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            trace.borrow().reports,
            [off, [0, 0xff, 2, 0, 0, 0, 0, 0, 0], off]
        );
    }
}

struct Hint<'a> {
    value: Option<&'a CStr>,
    writes: &'a RefCell<Vec<Option<CString>>>,
    fail_at: Option<usize>,
}

impl ControllerHint for Hint<'_> {
    fn controllers_only(&self) -> bool {
        self.value != Some(c"0")
    }

    fn get(&self) -> Option<CString> {
        self.value.map(CStr::to_owned)
    }

    fn set(&mut self, value: Option<&CStr>) -> bool {
        let mut writes = self.writes.borrow_mut();
        writes.push(value.map(CStr::to_owned));
        self.fail_at != Some(writes.len())
    }
}

#[test]
fn discovery_scopes_the_filter_to_search_and_restores_before_writes() {
    for previous in [None, Some(c"1"), Some(c"true")] {
        let writes = RefCell::new(Vec::new());
        let mut filter = Filter::begin(Hint {
            value: previous,
            writes: &writes,
            fail_at: None,
        })
        .unwrap();
        assert_eq!(*writes.borrow(), [Some(c"0".to_owned())]);
        filter.restore().unwrap();
        assert_eq!(
            *writes.borrow(),
            [Some(c"0".to_owned()), previous.map(CStr::to_owned)]
        );
        drop(filter);
        assert_eq!(writes.borrow().len(), 2);
    }
    let writes = RefCell::new(Vec::new());
    drop(
        Filter::begin(Hint {
            value: Some(c"0"),
            writes: &writes,
            fail_at: None,
        })
        .unwrap(),
    );
    assert!(writes.borrow().is_empty());
}

#[test]
fn discovery_aborts_on_hint_errors_and_drop_restores_on_early_returns() {
    let writes = RefCell::new(Vec::new());
    let hint = |fail_at| Hint {
        value: None,
        writes: &writes,
        fail_at,
    };
    assert!(Filter::begin(hint(Some(1))).is_err());
    assert_eq!(*writes.borrow(), [Some(c"0".to_owned())]);
    writes.borrow_mut().clear();
    drop(Filter::begin(hint(None)).unwrap());
    assert_eq!(*writes.borrow(), [Some(c"0".to_owned()), None]);
    writes.borrow_mut().clear();
    let mut filter = Filter::begin(hint(Some(2))).unwrap();
    assert!(filter.restore().is_err());
    drop(filter);
    assert_eq!(*writes.borrow(), [Some(c"0".to_owned()), None, None]);
}
