//! What macOS says about the microphone and the screen, for the wake phrase's
//! pauses: someone else is using the microphone (a call), the input is a
//! Bluetooth headset (holding it open would degrade its sound), or the screen
//! is locked. Plain CoreAudio and CoreGraphics C calls.

use std::ffi::c_void;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

const fn fcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}
const SYSTEM_OBJECT: u32 = 1;
const GLOBAL: u32 = fcc(b"glob");
const DEFAULT_INPUT: u32 = fcc(b"dIn ");
const TRANSPORT: u32 = fcc(b"tran");
const PROCESS_LIST: u32 = fcc(b"prs#");
const PROCESS_PID: u32 = fcc(b"ppid");
const PROCESS_RUNNING_INPUT: u32 = fcc(b"piri");
const BLUETOOTH: u32 = fcc(b"blue");
const BLUETOOTH_LE: u32 = fcc(b"blea");

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> i32;
    fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
}

fn get_u32(object: u32, selector: u32) -> Option<u32> {
    let address = Address { selector, scope: GLOBAL, element: 0 };
    let (mut value, mut size) = (0u32, std::mem::size_of::<u32>() as u32);
    // SAFETY: a u32 property read into a u32.
    let status = unsafe { AudioObjectGetPropertyData(object, &address, 0, std::ptr::null(), &mut size, (&mut value as *mut u32).cast()) };
    (status == 0).then_some(value)
}

fn get_i32(object: u32, selector: u32) -> Option<i32> {
    get_u32(object, selector).map(|v| v as i32)
}

/// The default input is a Bluetooth device.
pub fn input_is_bluetooth() -> bool {
    get_u32(SYSTEM_OBJECT, DEFAULT_INPUT).and_then(|device| get_u32(device, TRANSPORT)).is_some_and(|t| t == BLUETOOTH || t == BLUETOOTH_LE)
}

/// Another process is recording from a microphone right now.
pub fn someone_else_records() -> bool {
    let address = Address { selector: PROCESS_LIST, scope: GLOBAL, element: 0 };
    let mut size = 0u32;
    // SAFETY: size query, then a read into a buffer of that many bytes.
    unsafe {
        if AudioObjectGetPropertyDataSize(SYSTEM_OBJECT, &address, 0, std::ptr::null(), &mut size) != 0 || size == 0 {
            return false;
        }
        let mut objects = vec![0u32; size as usize / std::mem::size_of::<u32>()];
        if AudioObjectGetPropertyData(SYSTEM_OBJECT, &address, 0, std::ptr::null(), &mut size, objects.as_mut_ptr().cast()) != 0 {
            return false;
        }
        let me = std::process::id() as i32;
        objects.iter().any(|&p| get_i32(p, PROCESS_PID).is_some_and(|pid| pid != me) && get_u32(p, PROCESS_RUNNING_INPUT) == Some(1))
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFStringCreateWithCString(alloc: *const c_void, s: *const std::ffi::c_char, encoding: u32) -> *const c_void;
    fn CFBooleanGetValue(b: *const c_void) -> u8;
    fn CFRelease(obj: *const c_void);
}

/// The screen is locked (or the login window is up).
pub fn screen_locked() -> bool {
    // SAFETY: Core Foundation create/copy calls, each released once.
    unsafe {
        let dict = CGSessionCopyCurrentDictionary();
        if dict.is_null() {
            return true; // no GUI session: nobody to talk to
        }
        let key = CFStringCreateWithCString(std::ptr::null(), c"CGSSessionScreenIsLocked".as_ptr(), 0x0800_0100);
        let value = CFDictionaryGetValue(dict, key);
        let locked = !value.is_null() && CFBooleanGetValue(value) != 0;
        CFRelease(key);
        CFRelease(dict);
        locked
    }
}

#[cfg(test)]
mod tests {
    /// What this Mac reports right now; for a person to read, not to assert.
    #[test]
    #[ignore]
    fn report() {
        println!("locked={} bluetooth={} someone_else_records={}", super::screen_locked(), super::input_is_bluetooth(), super::someone_else_records());
    }
}
