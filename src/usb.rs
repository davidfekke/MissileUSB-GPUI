//! Local HID support for the stock Dream Cheeky USB desktop toy.
mod device;
mod discovery;

pub(crate) use device::{Command, Direction};
pub(crate) use discovery::Monitor;

use std::sync::mpsc;

// A fresh sender for each USB connection prevents carrying a press across a reconnect.
pub(crate) enum Event {
    Connected(mpsc::Sender<Request>),
    Disconnected,
    Error(String),
    Status(&'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Request {
    Press(Command),
    Release(Direction),
    Cancel,
}
