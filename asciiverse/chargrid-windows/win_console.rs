// Asciiverse: the Windows console under chargrid's ANSI terminal code.
//
// The Unix code puts /dev/tty in raw mode with termios and reads the bytes
// the terminal sends. Here the console is put in the equivalent mode
// (no line editing, no echo, Ctrl-C as a key, VT output on) and its input
// records are turned into the bytes an xterm would send, the ones the
// embedded xterm-256color terminfo lists, so the rest of the crate parses
// them as on Unix. One copy of this file in each patched crate, the same
// in all of them.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::io::AsRawHandle;

type HANDLE = *mut c_void;
type BOOL = i32;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct COORD {
    x: i16,
    y: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SMALL_RECT {
    left: i16,
    top: i16,
    right: i16,
    bottom: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CONSOLE_SCREEN_BUFFER_INFO {
    size: COORD,
    cursor: COORD,
    attributes: u16,
    window: SMALL_RECT,
    maximum_window_size: COORD,
}

// The event union is 16 bytes; key and mouse records are read from it.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct INPUT_RECORD {
    event_type: u16,
    _pad: u16,
    event: [u32; 4],
}

const KEY_EVENT: u16 = 0x0001;
const MOUSE_EVENT: u16 = 0x0002;

const ENABLE_PROCESSED_OUTPUT: u32 = 0x0001;
const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
const DISABLE_NEWLINE_AUTO_RETURN: u32 = 0x0008;
const ENABLE_WINDOW_INPUT: u32 = 0x0008;
const ENABLE_MOUSE_INPUT: u32 = 0x0010;
const ENABLE_EXTENDED_FLAGS: u32 = 0x0080;

const CP_UTF8: u32 = 65001;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetConsoleMode(h: HANDLE, mode: *mut u32) -> BOOL;
    fn SetConsoleMode(h: HANDLE, mode: u32) -> BOOL;
    fn GetConsoleOutputCP() -> u32;
    fn SetConsoleOutputCP(cp: u32) -> BOOL;
    fn GetNumberOfConsoleInputEvents(h: HANDLE, n: *mut u32) -> BOOL;
    fn ReadConsoleInputW(h: HANDLE, buf: *mut INPUT_RECORD, len: u32, read: *mut u32) -> BOOL;
    fn GetConsoleScreenBufferInfo(h: HANDLE, info: *mut CONSOLE_SCREEN_BUFFER_INFO) -> BOOL;
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
}

pub struct WinConsole {
    input: File,
    output: File,
    original_input_mode: u32,
    original_output_mode: u32,
    original_output_cp: u32,
    high_surrogate: Option<u16>,
    buttons: u32,
}

fn check(ok: BOOL) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl WinConsole {
    pub fn new() -> io::Result<Self> {
        let input = OpenOptions::new().read(true).write(true).open("CONIN$")?;
        let output = OpenOptions::new().read(true).write(true).open("CONOUT$")?;
        let (hi, ho) = (input.as_raw_handle() as HANDLE, output.as_raw_handle() as HANDLE);
        let mut original_input_mode = 0;
        let mut original_output_mode = 0;
        unsafe {
            check(GetConsoleMode(hi, &mut original_input_mode))?;
            check(GetConsoleMode(ho, &mut original_output_mode))?;
        }
        let original_output_cp = unsafe { GetConsoleOutputCP() };
        // raw input: no line editing, no echo, Ctrl-C arrives as a key
        // (ENABLE_PROCESSED_INPUT off), no quick edit so the mouse reaches
        // the game; resizes are seen by asking for the size every frame
        unsafe {
            check(SetConsoleMode(
                hi,
                ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS,
            ))?;
            let vt = ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            if SetConsoleMode(ho, vt | DISABLE_NEWLINE_AUTO_RETURN) == 0 {
                check(SetConsoleMode(ho, vt))?;
            }
            SetConsoleOutputCP(CP_UTF8);
        }
        Ok(Self {
            input,
            output,
            original_input_mode,
            original_output_mode,
            original_output_cp,
            high_surrogate: None,
            buttons: 0,
        })
    }

    /// Columns and rows of the visible window.
    pub fn size(&self) -> io::Result<(u16, u16)> {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        unsafe {
            check(GetConsoleScreenBufferInfo(
                self.output.as_raw_handle() as HANDLE,
                &mut info,
            ))?;
        }
        let w = info.window;
        let cols = (w.right - w.left + 1).max(0) as u16;
        let rows = (w.bottom - w.top + 1).max(0) as u16;
        if cols == 0 || rows == 0 {
            Err(io::Error::other("console has no size"))
        } else {
            Ok((cols, rows))
        }
    }

    fn window_top_left(&self) -> (i32, i32) {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        unsafe {
            GetConsoleScreenBufferInfo(self.output.as_raw_handle() as HANDLE, &mut info);
        }
        (info.window.left as i32, info.window.top as i32)
    }

    pub fn send(&mut self, data: &str) -> io::Result<()> {
        self.output.write_all(data.as_bytes())?;
        self.output.flush()
    }

    /// Waits at most `ms` milliseconds for input; true if some arrived.
    pub fn wait(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.input.as_raw_handle() as HANDLE, ms) == 0 }
    }

    /// Appends what the user typed since the last call, as xterm bytes,
    /// without blocking.
    pub fn read_polling(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        let h = self.input.as_raw_handle() as HANDLE;
        loop {
            let mut n = 0;
            unsafe { check(GetNumberOfConsoleInputEvents(h, &mut n))? };
            if n == 0 {
                return Ok(());
            }
            let mut records = [INPUT_RECORD::default(); 64];
            let mut got = 0;
            unsafe { check(ReadConsoleInputW(h, records.as_mut_ptr(), 64, &mut got))? };
            for r in &records[..got as usize] {
                match r.event_type {
                    KEY_EVENT => self.key(r, buf),
                    MOUSE_EVENT => self.mouse(r, buf),
                    _ => {}
                }
            }
        }
    }

    fn key(&mut self, r: &INPUT_RECORD, buf: &mut Vec<u8>) {
        let e = r.event;
        let key_down = e[0] != 0;
        let repeat = (e[1] & 0xffff) as u16;
        let vk = (e[1] >> 16) as u16;
        let unit = (e[2] >> 16) as u16;
        if !key_down {
            return;
        }
        let seq: Option<&[u8]> = match vk {
            0x26 => Some(b"\x1bOA"),   // up
            0x28 => Some(b"\x1bOB"),   // down
            0x27 => Some(b"\x1bOC"),   // right
            0x25 => Some(b"\x1bOD"),   // left
            0x24 => Some(b"\x1bOH"),   // home
            0x23 => Some(b"\x1bOF"),   // end
            0x21 => Some(b"\x1b[5~"),  // page up
            0x22 => Some(b"\x1b[6~"),  // page down
            0x2d => Some(b"\x1b[2~"),  // insert
            0x2e => Some(b"\x1b[3~"),  // delete
            0x70 => Some(b"\x1bOP"),   // F1
            0x71 => Some(b"\x1bOQ"),
            0x72 => Some(b"\x1bOR"),
            0x73 => Some(b"\x1bOS"),
            0x74 => Some(b"\x1b[15~"), // F5
            0x75 => Some(b"\x1b[17~"),
            0x76 => Some(b"\x1b[18~"),
            0x77 => Some(b"\x1b[19~"),
            0x78 => Some(b"\x1b[20~"),
            0x79 => Some(b"\x1b[21~"),
            0x7a => Some(b"\x1b[23~"),
            0x7b => Some(b"\x1b[24~"), // F12
            0x08 => Some(b"\x7f"),     // backspace, as xterm sends it
            _ => None,
        };
        for _ in 0..repeat.max(1) {
            if let Some(seq) = seq {
                self.high_surrogate = None;
                buf.extend_from_slice(seq);
            } else if unit != 0 {
                self.unit(unit, buf);
            }
        }
    }

    fn unit(&mut self, unit: u16, buf: &mut Vec<u8>) {
        let units: Vec<u16> = match (self.high_surrogate.take(), unit) {
            (_, 0xd800..=0xdbff) => {
                self.high_surrogate = Some(unit);
                return;
            }
            (Some(high), 0xdc00..=0xdfff) => vec![high, unit],
            (_, _) => vec![unit],
        };
        for c in char::decode_utf16(units).flatten() {
            let mut b = [0; 4];
            buf.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
        }
    }

    // the X10 mouse reports chargrid reads: ESC [ M, button + 32, then
    // column and row + 33 (zero-based)
    fn mouse(&mut self, r: &INPUT_RECORD, buf: &mut Vec<u8>) {
        let e = r.event;
        let (left, top) = self.window_top_left();
        let x = (e[0] & 0xffff) as i16 as i32 - left;
        let y = (e[0] >> 16) as i16 as i32 - top;
        let state = e[1];
        let flags = e[3];
        let pressed = state & 0x7;
        let b = if flags & 0x4 != 0 {
            // vertical wheel: up if the high word is positive
            if ((state >> 16) as i16) > 0 { 64 } else { 65 }
        } else if flags & 0x8 != 0 {
            if ((state >> 16) as i16) > 0 { 67 } else { 66 }
        } else if flags & 0x1 != 0 {
            // moved: with the held button, else no button
            let held = match pressed {
                0 => 3,
                p if p & 1 != 0 => 0,
                p if p & 4 != 0 => 1,
                _ => 2,
            };
            self.buttons = pressed;
            held + 32
        } else {
            let newly = pressed & !self.buttons;
            self.buttons = pressed;
            if newly & 1 != 0 {
                0
            } else if newly & 4 != 0 {
                1
            } else if newly & 2 != 0 {
                2
            } else {
                3 // release
            }
        };
        let clamp = |v: i32| (v + 33).clamp(33, 255) as u8;
        buf.extend_from_slice(&[0x1b, b'[', b'M', b as u8 + 32, clamp(x), clamp(y)]);
    }
}

impl Drop for WinConsole {
    fn drop(&mut self) {
        unsafe {
            SetConsoleMode(self.input.as_raw_handle() as HANDLE, self.original_input_mode);
            SetConsoleMode(self.output.as_raw_handle() as HANDLE, self.original_output_mode);
            SetConsoleOutputCP(self.original_output_cp);
        }
    }
}
