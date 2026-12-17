//! The worker owns all reports and all state. No polling tasks can outlive a session.
use super::{Event, Request};
use hidapi::{HidDevice, HidError, HidResult};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const REPORT_SIZE: usize = 8;
const MOVE_TIMEOUT: Duration = Duration::from_secs(10);
const CYCLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Move(Direction),
    Stop,
    Fire,
}

impl Command {
    // HIDAPI expects an extra leading report ID. IOKit took it separately.
    fn report(self) -> [u8; REPORT_SIZE + 1] {
        let mut bytes = [0; REPORT_SIZE + 1];
        bytes[1] = match self {
            Self::Stop => return bytes,
            Self::Move(Direction::Up) => 0x01,
            Self::Move(Direction::Down) => 0x02,
            Self::Move(Direction::Left) => 0x04,
            Self::Move(Direction::Right) => 0x08,
            Self::Fire => 0x10,
        };
        bytes[2] = 0x02;
        bytes
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
struct Status([u8; 2]);

impl Status {
    fn parse(input: &[u8]) -> Result<Self, String> {
        // An unnumbered input report normally has no ID. Only strip an
        // explicit zero when it precedes the entire eight-byte payload.
        let payload = match input {
            [0, rest @ ..] if rest.len() == REPORT_SIZE => rest,
            bytes if (2..=REPORT_SIZE).contains(&bytes.len()) => bytes,
            _ => return Err(format!("Invalid HID input ({} bytes)", input.len())),
        };
        Ok(Self([payload[0], payload[1]]))
    }

    fn at_limit(self, direction: Direction) -> bool {
        let (index, mask) = match direction {
            Direction::Up => (0, 0x80),
            Direction::Down => (0, 0x40),
            Direction::Left => (1, 0x04),
            Direction::Right => (1, 0x08),
        };
        self.0[index] & mask != 0
    }

    fn busy(self) -> bool {
        self.0[1] & 0x80 != 0
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    #[default]
    Idle,
    Moving(Direction),
    AwaitingStart,
    AwaitingCompletion,
}

#[derive(Default)]
struct State {
    status: Status,
    activity: Activity,
    deadline: Option<Instant>,
}

// State transitions return the single report (if any) to send plus a UI caption.
type Action = (Option<Command>, &'static str);

impl State {
    fn stop(&mut self, caption: &'static str) -> Action {
        self.activity = Activity::Idle;
        self.deadline = None;
        (Some(Command::Stop), caption)
    }

    fn request(&mut self, request: Request, now: Instant) -> Option<Action> {
        let command = match request {
            Request::Release(d) if self.activity != Activity::Moving(d) => return None,
            Request::Cancel if self.activity == Activity::Idle => return None,
            Request::Cancel | Request::Release(_) => return Some(self.stop("Connected")),
            Request::Press(cmd) => cmd,
        };
        let (activity, timeout, caption) = match command {
            Command::Stop => return Some(self.stop("Connected")),
            _ if self.activity != Activity::Idle || self.status.busy() => {
                return Some((None, "Busy"));
            }
            Command::Move(d) if self.status.at_limit(d) => return Some(self.stop("Limit reached")),
            Command::Move(d) => (Activity::Moving(d), MOVE_TIMEOUT, "Moving"),
            Command::Fire => (Activity::AwaitingStart, CYCLE_TIMEOUT, "Busy"),
        };
        self.activity = activity;
        self.deadline = Some(now + timeout);
        Some((Some(command), caption))
    }

    fn update(&mut self, status: Option<Status>, now: Instant) -> Option<Action> {
        let was_busy = self.status.busy();
        if let Some(report) = status {
            self.status = report;
        }
        if self.deadline.is_some_and(|end| now >= end) {
            return Some(self.stop("USB operation timed out"));
        }
        let status = status?;
        match self.activity {
            Activity::Moving(d) if status.at_limit(d) => Some(self.stop("Limit reached")),
            Activity::AwaitingStart if status.busy() => {
                self.activity = Activity::AwaitingCompletion;
                None
            }
            Activity::AwaitingCompletion if !status.busy() => Some(self.stop("Connected")),
            Activity::Idle if status.busy() != was_busy => {
                Some((None, if status.busy() { "Busy" } else { "Connected" }))
            }
            _ => None,
        }
    }
}

pub(super) trait Reports {
    fn read(&self, buf: &mut [u8]) -> HidResult<usize>;
    fn send(&self, cmd: Command) -> HidResult<()>;
}

impl Reports for HidDevice {
    fn read(&self, buf: &mut [u8]) -> HidResult<usize> {
        self.read_timeout(buf, 10)
    }

    fn send(&self, cmd: Command) -> HidResult<()> {
        let report = cmd.report();
        // Match the working Swift implementation: IOHIDDeviceSetReport with
        // kIOHIDReportTypeOutput (control-endpoint Set_Report). hidapi's
        // write() may route to an interrupt OUT endpoint and can time out on
        // macOS for this device (IOHIDDeviceSetReport failed: 0xE00002D6).
        self.send_output_report(&report)
    }
}

pub(super) fn serve(
    device: &impl Reports,
    events: &async_channel::Sender<Event>,
    quit: &mpsc::Receiver<()>,
) -> Result<(), String> {
    let (tx, commands) = mpsc::channel();
    if events.try_send(Event::Connected(tx)).is_err() {
        return Ok(());
    }
    let mut state = State::default();
    let mut buf = [0; REPORT_SIZE + 2];
    let mut needs_stop = false;
    let mut apply = |state: &mut State, (command, caption): Action| -> Result<(), String> {
        if let Some(cmd) = command {
            needs_stop = cmd != Command::Stop;
            if let Err(err) = device.send(cmd) {
                needs_stop = false;
                // Dream Cheeky launchers occasionally time out on control writes
                // (IOHIDDeviceSetReport 0xE00002D6 on macOS). Treat as transient:
                // keep the session alive (matching the Swift app, which logs and
                // continues) so the user can retry without a reconnect loop.
                state.activity = Activity::Idle;
                state.deadline = None;
                let _ = events.try_send(Event::Status("USB I/O timeout (retry)"));
                eprintln!("USB write failed (keeping session): {err}");
                return Ok(());
            }
        }
        let _ = events.try_send(Event::Status(caption));
        Ok(())
    };

    let result = (|| {
        loop {
            if !matches!(quit.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                break Ok(());
            }
            match commands.try_recv() {
                Ok(request) => {
                    if let Some(action) = state.request(request, Instant::now()) {
                        apply(&mut state, action)?;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => break Ok(()),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            let n = device
                .read(&mut buf)
                .map_err(|e| format!("USB read failed: {e}"))?;
            let status = if n == 0 {
                None
            } else {
                Some(Status::parse(&buf[..n])?)
            };
            if let Some(action) = state.update(status, Instant::now()) {
                apply(&mut state, action)?;
            }
        }
    })();

    if needs_stop {
        // Best effort on the original handle only. Never retry on a new connection.
        let _ = device.send(Command::Stop);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use Command::{Fire, Move, Stop};
    use Direction::{Down, Left, Right, Up};
    use Request::{Cancel, Press, Release};
    use std::cell::RefCell;

    #[test]
    fn reports_match_the_swift_payloads_with_a_separate_id_byte() {
        assert_eq!(Stop.report(), [0; 9]);
        for (command, code) in [
            (Move(Up), 1),
            (Move(Down), 2),
            (Move(Left), 4),
            (Move(Right), 8),
            (Fire, 16),
        ] {
            assert_eq!(command.report(), [0, code, 2, 0, 0, 0, 0, 0, 0]);
        }
    }

    #[test]
    fn handles_unnumbered_and_padded_inputs_without_losing_a_zero_first_byte() {
        let expected = Status([0, 0x84]);
        assert_eq!(Status::parse(&[0, 0x84]).unwrap(), expected);
        let mut padded = [0; REPORT_SIZE + 1];
        padded[2] = 0x84;
        assert_eq!(Status::parse(&padded[1..]).unwrap(), expected);
        assert_eq!(Status::parse(&padded).unwrap(), expected);
        assert!(Status::parse(&[1; 9]).is_err());
        assert!(Status::parse(&[0; 10]).is_err());
        assert!(Status::parse(&[0]).is_err());
        assert!(Status::parse(&[]).is_err());
    }

    #[test]
    fn limits_apply_before_and_during_movement_only_in_the_matching_direction() {
        let now = Instant::now();
        let cases = [
            (Up, [0x80, 0]),
            (Down, [0x40, 0]),
            (Left, [0, 0x04]),
            (Right, [0, 0x08]),
        ];
        for (dir, bytes) in cases {
            let mut state = State::default();
            for (other, _) in cases {
                assert_eq!(Status(bytes).at_limit(other), dir == other);
            }
            assert_eq!(
                state.request(Press(Move(dir)), now).unwrap().0,
                Some(Move(dir))
            );
            assert_eq!(
                state.update(Some(Status(bytes)), now).unwrap().0,
                Some(Stop)
            );
            assert_eq!(state.request(Press(Move(dir)), now).unwrap().0, Some(Stop));
            assert_eq!(state.activity, Activity::Idle);
            assert_eq!(state.request(Release(dir), now), None);
        }
    }

    #[test]
    fn stale_releases_do_not_cancel_a_new_press() {
        let mut state = State::default();
        let now = Instant::now();
        state.request(Press(Move(Left)), now);
        assert_eq!(state.request(Release(Left), now).unwrap().0, Some(Stop));
        state.request(Press(Move(Right)), now);
        assert!(state.request(Release(Left), now).is_none());
        assert_eq!(state.activity, Activity::Moving(Right));
        assert_eq!(state.request(Cancel, now).unwrap().0, Some(Stop));
        assert_eq!(state.request(Cancel, now), None);
    }

    #[test]
    fn completion_requires_a_busy_then_idle_transition() {
        let mut state = State::default();
        let now = Instant::now();
        let busy = Status([0, 0x80]);
        let idle = Status::default();
        assert_eq!(state.request(Press(Fire), now).unwrap().0, Some(Fire));
        assert_eq!(state.update(Some(idle), now), None);
        assert_eq!(state.request(Press(Fire), now).unwrap().0, None);
        assert_eq!(state.update(Some(busy), now), None);
        assert_eq!(state.request(Press(Move(Up)), now).unwrap().0, None);
        assert_eq!(state.request(Release(Up), now), None);
        assert_eq!(state.update(Some(idle), now).unwrap().0, Some(Stop));
        assert_eq!(state.activity, Activity::Idle);
        assert_eq!(state.update(Some(idle), now), None);
    }

    #[test]
    fn a_silent_device_cannot_leave_a_command_running_forever() {
        for command in [Fire, Move(Up)] {
            let mut state = State::default();
            let now = Instant::now();
            state.request(Press(command), now);
            let end = state.deadline.unwrap();
            assert_eq!(state.update(None, end).unwrap().0, Some(Stop));
            assert_eq!(state.update(None, end), None);
            assert_eq!(state.activity, Activity::Idle);
        }
    }

    #[test]
    fn stop_cancels_the_pending_completion() {
        let mut state = State::default();
        let now = Instant::now();
        state.request(Press(Fire), now);
        state.update(Some(Status([0, 0x80])), now);
        assert_eq!(state.request(Press(Stop), now).unwrap().0, Some(Stop));
        assert_eq!(state.update(Some(Status::default()), now).unwrap().0, None);
        assert!(state.deadline.is_none());
    }

    // The fake receives the same session sender as GPUI and produces inputs
    // on demand. No HID API is initialized, even if a device is attached.
    struct Fake<'a> {
        events: &'a async_channel::Receiver<Event>,
        sender: RefCell<Option<mpsc::Sender<Request>>>,
        sent: RefCell<Vec<Command>>,
        fail_write: bool,
    }

    impl Reports for Fake<'_> {
        fn read(&self, _: &mut [u8]) -> HidResult<usize> {
            if self.sender.borrow().is_some() {
                return Err(HidError::HidApiError {
                    message: "disconnected".into(),
                });
            }
            let Event::Connected(tx) = self.events.try_recv().unwrap() else {
                panic!("connection missing")
            };
            tx.send(Press(Move(Left))).unwrap();
            *self.sender.borrow_mut() = Some(tx);
            Ok(0)
        }

        fn send(&self, cmd: Command) -> HidResult<()> {
            self.sent.borrow_mut().push(cmd);
            if self.fail_write && cmd != Stop {
                return Err(HidError::HidApiErrorEmpty);
            }
            Ok(())
        }
    }

    #[test]
    fn read_errors_stop_the_original_session_and_invalidate_the_old_sender() {
        let (events, rx) = async_channel::unbounded();
        let (_shutdown, quit) = mpsc::channel();
        let fake = Fake {
            events: &rx,
            sender: RefCell::default(),
            sent: RefCell::default(),
            fail_write: false,
        };
        let err = serve(&fake, &events, &quit).unwrap_err();
        assert!(err.contains("read"));
        assert_eq!(*fake.sent.borrow(), [Move(Left), Stop]);
        assert!(
            fake.sender
                .into_inner()
                .unwrap()
                .send(Press(Move(Up)))
                .is_err()
        );
    }

    #[test]
    fn write_errors_are_transient_and_do_not_kill_the_session() {
        let (events, rx) = async_channel::unbounded();
        let (_shutdown, quit) = mpsc::channel();
        let fake = Fake {
            events: &rx,
            sender: RefCell::default(),
            sent: RefCell::default(),
            fail_write: true,
        };
        let err = serve(&fake, &events, &quit).unwrap_err();
        // The write failure is swallowed so the session can retry; the session
        // later exits from the fake's subsequent read error.
        assert!(err.contains("read"));
        // The failed command was attempted, but no stop was forced by the write error.
        assert_eq!(*fake.sent.borrow(), [Move(Left)]);
    }

    #[test]
    fn shutdown_while_idle_writes_nothing() {
        let (events, rx) = async_channel::unbounded();
        let (shutdown, quit) = mpsc::channel();
        shutdown.send(()).unwrap();
        let fake = Fake {
            events: &rx,
            sender: RefCell::default(),
            sent: RefCell::default(),
            fail_write: false,
        };
        serve(&fake, &events, &quit).unwrap();
        assert!(fake.sent.borrow().is_empty());
    }
}
