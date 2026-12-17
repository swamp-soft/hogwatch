//! Read-only access to the System Management Controller through the AppleSMC user client. A normal
//! user can read it without a prompt or elevated rights. Apple does not document this interface,
//! so every key is optional, every value is decoded by the type the firmware reports, and nothing
//! is ever written.
use std::collections::HashMap;
use std::ffi::{c_char, c_void};

use mach2::kern_return::{KERN_SUCCESS, kern_return_t};
use mach2::port::mach_port_t;

/// The AppleSMC struct method that carries every request.
const HANDLE_EVENT: u32 = 2;
const READ_BYTES: u8 = 5;
const READ_KEY_INFO: u8 = 9;
/// The largest value an SMC message carries.
const MAX_BYTES: usize = 32;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: mach_port_t, matching: *mut c_void) -> mach_port_t;
    fn IOServiceOpen(
        service: mach_port_t,
        owning_task: mach_port_t,
        kind: u32,
        connect: *mut mach_port_t,
    ) -> kern_return_t;
    fn IOServiceClose(connect: mach_port_t) -> kern_return_t;
    fn IOObjectRelease(object: mach_port_t) -> kern_return_t;
    fn IOConnectCallStructMethod(
        connection: mach_port_t,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> kern_return_t;
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Version {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PowerLimit {
    version: u16,
    length: u16,
    cpu: u32,
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
struct KeyInfo {
    size: u32,
    kind: u32,
    attributes: u8,
}

/// The AppleSMC message layout. The kernel copies exactly this many bytes in and out.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Message {
    key: u32,
    version: Version,
    limit: PowerLimit,
    info: KeyInfo,
    result: u8,
    status: u8,
    command: u8,
    data32: u32,
    bytes: [u8; MAX_BYTES],
}

const _: () = assert!(size_of::<Message>() == 80);

/// An open AppleSMC connection, closed on drop.
pub(super) struct Smc {
    connection: mach_port_t,
    infos: HashMap<u32, Option<KeyInfo>>,
}

impl Smc {
    pub(super) fn open() -> Option<Self> {
        // SAFETY: the argument is a NUL-terminated static string. IOServiceMatching returns a new
        // matching dictionary or null.
        let matching = unsafe { IOServiceMatching(c"AppleSMC".as_ptr()) };
        if matching.is_null() {
            return None;
        }
        // SAFETY: port 0 selects the default main port. The call consumes the matching
        // dictionary's reference whatever it returns, and returns a service we must release.
        let service = unsafe { IOServiceGetMatchingService(0, matching) };
        if service == 0 {
            return None;
        }
        let mut connection = 0;
        // SAFETY: `service` is a valid service from the call above and `connection` is a valid
        // out pointer. mach_task_self returns this task's send right without adding a reference.
        let result = unsafe {
            IOServiceOpen(
                service,
                mach2::traps::mach_task_self(),
                0,
                &raw mut connection,
            )
        };
        // SAFETY: releases the reference IOServiceGetMatchingService returned. The open
        // connection holds its own.
        unsafe { IOObjectRelease(service) };
        (result == KERN_SUCCESS && connection != 0).then(|| Self {
            connection,
            infos: HashMap::new(),
        })
    }

    fn call(&self, input: &Message) -> Option<Message> {
        let mut output = Message::default();
        let mut size = size_of::<Message>();
        // SAFETY: both pointers refer to live, properly aligned Message values of the size passed.
        // The kernel writes at most `size` bytes to `output` and reports how many it wrote.
        let result = unsafe {
            IOConnectCallStructMethod(
                self.connection,
                HANDLE_EVENT,
                std::ptr::from_ref(input).cast(),
                size_of::<Message>(),
                std::ptr::from_mut(&mut output).cast(),
                &raw mut size,
            )
        };
        (result == KERN_SUCCESS && size == size_of::<Message>() && output.result == 0)
            .then_some(output)
    }

    /// A key's size and type, remembered for the life of the connection. A missing key is
    /// remembered too, so it costs one request.
    fn info(&mut self, key: u32) -> Option<KeyInfo> {
        if let Some(info) = self.infos.get(&key) {
            return *info;
        }
        let info = self
            .call(&Message {
                key,
                command: READ_KEY_INFO,
                ..Message::default()
            })
            .map(|reply| reply.info)
            .filter(|info| (1..=MAX_BYTES as u32).contains(&info.size));
        self.infos.insert(key, info);
        info
    }

    /// The numeric value of a four-character key, or None if it is missing or not a number.
    pub(super) fn read(&mut self, key: &[u8; 4]) -> Option<f32> {
        let key = u32::from_be_bytes(*key);
        let info = self.info(key)?;
        let reply = self.call(&Message {
            key,
            info: KeyInfo {
                size: info.size,
                ..KeyInfo::default()
            },
            command: READ_BYTES,
            ..Message::default()
        })?;
        decode(&info.kind.to_be_bytes(), &reply.bytes[..info.size as usize])
    }
}

impl Drop for Smc {
    fn drop(&mut self) {
        // SAFETY: closes the connection IOServiceOpen returned. Nothing uses it afterwards.
        unsafe { IOServiceClose(self.connection) };
    }
}

/// A value in the units the firmware uses. `flt ` is a host-order float (Apple silicon). The
/// fixed-point and integer types are big-endian.
pub(super) fn decode(kind: &[u8; 4], bytes: &[u8]) -> Option<f32> {
    let value = match (kind, bytes) {
        (b"flt ", &[a, b, c, d]) => f32::from_ne_bytes([a, b, c, d]),
        (b"fpe2", &[a, b]) => f32::from(u16::from_be_bytes([a, b])) / 4.,
        (b"sp78", &[a, b]) => f32::from(i16::from_be_bytes([a, b])) / 256.,
        (b"ui8 ", &[a]) => f32::from(a),
        (b"ui16", &[a, b]) => f32::from(u16::from_be_bytes([a, b])),
        _ => return None,
    };
    value.is_finite().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_each_reported_type_and_rejects_the_rest() {
        assert_eq!(decode(b"flt ", &48.25f32.to_ne_bytes()), Some(48.25));
        assert_eq!(decode(b"flt ", &f32::NAN.to_ne_bytes()), None);
        // 1350 RPM as Intel fpe2 and 42.5 °C as sp78.
        assert_eq!(decode(b"fpe2", &[0x15, 0x18]), Some(1350.));
        assert_eq!(decode(b"sp78", &[0x2a, 0x80]), Some(42.5));
        assert_eq!(decode(b"sp78", &[0xff, 0x00]), Some(-1.));
        assert_eq!(decode(b"ui8 ", &[2]), Some(2.));
        assert_eq!(decode(b"ui16", &[0x01, 0x00]), Some(256.));
        // Wrong length or an unknown type is never guessed.
        assert_eq!(decode(b"flt ", &[0, 0]), None);
        assert_eq!(decode(b"sp78", &[0x2a]), None);
        assert_eq!(decode(b"ch8*", b"text"), None);
    }

    #[test]
    #[ignore = "needs a Mac with an SMC; run with --ignored"]
    fn reads_this_macs_smc() {
        let mut smc = Smc::open().expect("AppleSMC opens as a normal user");
        let fans = smc.read(b"FNum").expect("FNum");
        assert!((0. ..=8.).contains(&fans));
        assert_eq!(smc.read(b"NoKy"), None);
        assert_eq!(smc.read(b"NoKy"), None);
    }
}
