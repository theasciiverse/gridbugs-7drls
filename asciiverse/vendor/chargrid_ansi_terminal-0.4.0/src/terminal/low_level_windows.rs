// Asciiverse: the Windows console in place of termios (low_level.rs);
// the console work is in win_console.rs, the same in every patched crate.
use crate::error::{Error, Result};
use chargrid_runtime::Size;
use std::io;
#[allow(unused_imports)]
use std::time::Duration;

#[path = "win_console.rs"]
mod win_console;

pub struct LowLevel {
    console: win_console::WinConsole,
}

impl LowLevel {
    pub fn new() -> Result<Self> {
        Ok(Self {
            console: win_console::WinConsole::new()?,
        })
    }

    pub fn size(&self) -> Result<Size> {
        let (cols, rows) = self.console.size().map_err(Error::from)?;
        Ok(Size::new(cols as u32, rows as u32))
    }

    pub fn send(&mut self, data: &str) -> io::Result<()> {
        self.console.send(data)
    }

    pub fn read_polling(&mut self, buf: &mut Vec<u8>) -> Result<()> {
        self.console.read_polling(buf)?;
        Ok(())
    }
}
