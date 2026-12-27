//! Novation Launchpad Mini MK3: its pads are the Perform grid, and its
//! lights show what the engine says is playing.
//!
//! The logic is pure functions: MIDI bytes to a button, a button to a
//! [`Command`], the app's state to a [`Frame`] of lights, and lights to MIDI
//! bytes. [`Launchpad`] is the thin part that finds and talks to the device.
//! MIDI arrives on the system's own thread and is acted on by the UI thread;
//! nothing here touches the audio thread.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use mononym_engine::{MAX_CLIPS, Queued};

use crate::scene_lit;

/// How many tracks the pads show at once.
pub const PAD_COLUMNS: usize = 8;
/// How often to look for a Launchpad being plugged in or out.
const SCAN_EVERY: Duration = Duration::from_secs(2);
/// A press that waited longer than this (behind an open file dialog, say) is
/// dropped, so a pile of them can't all fire at once.
const STALE: Duration = Duration::from_secs(1);

// ------------------------------------------------------------- MIDI bytes

const SYSEX: [u8; 6] = [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0D];
const CMD_LIGHTS: u8 = 0x03;
const CMD_MODE: u8 = 0x0E;
/// The light spec type for a colour given as red, green and blue.
const RGB: u8 = 3;

// Light numbers in Programmer mode, which are also the note (pads) or
// controller (buttons) numbers. Pads count up from the bottom left: 11 is
// the bottom-left pad, 81 the top-left one.
const TOP_LEFT_ARROW: u8 = 93;
const TOP_RIGHT_ARROW: u8 = 94;
const TOP_SESSION: u8 = 95;
const TOP_DRUMS: u8 = 96;
const TOP_USER: u8 = 98;
const LOGO: u8 = 99;

fn sysex(body: &[u8]) -> Vec<u8> {
    let mut message = SYSEX.to_vec();
    message.extend_from_slice(body);
    message.push(0xF7);
    message
}

/// Asks for Programmer mode (every pad and light is ours) or Live mode (how
/// the device starts up).
fn mode_message(programmer: bool) -> Vec<u8> {
    sysex(&[CMD_MODE, u8::from(programmer)])
}

/// Asks the device which mode it's in.
fn mode_query() -> Vec<u8> {
    sysex(&[CMD_MODE])
}

/// Something the device told us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Message {
    Button {
        button: Button,
        down: bool,
    },
    /// The answer to [`mode_query`]: whether it's in Programmer mode.
    Mode {
        programmer: bool,
    },
}

/// A pad or button Mononym uses. Rows count down from the top, like scenes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Pad { row: usize, column: usize },
    Scene(usize),
    Left,
    Right,
    PlayStop,
    HoldToStop,
    StopAll,
}

fn read_message(bytes: &[u8]) -> Option<Message> {
    if let Some(body) = bytes.strip_prefix(&SYSEX) {
        return match body {
            [CMD_MODE, mode, 0xF7] => Some(Message::Mode {
                programmer: *mode == 1,
            }),
            _ => None,
        };
    }
    let &[status, number, value] = bytes else {
        return None;
    };
    let down = match status & 0xF0 {
        0x80 => false,
        0x90 | 0xB0 => value > 0,
        _ => return None,
    };
    button_at(number).map(|button| Message::Button { button, down })
}

fn button_at(number: u8) -> Option<Button> {
    let (tens, column) = (usize::from(number / 10), usize::from(number % 10));
    match (number, tens, column) {
        (TOP_LEFT_ARROW, ..) => Some(Button::Left),
        (TOP_RIGHT_ARROW, ..) => Some(Button::Right),
        (TOP_SESSION, ..) => Some(Button::PlayStop),
        (TOP_DRUMS, ..) => Some(Button::HoldToStop),
        (TOP_USER, ..) => Some(Button::StopAll),
        (_, 1..=8, 1..=8) => Some(Button::Pad {
            row: 8 - tens,
            column: column - 1,
        }),
        (_, 1..=8, 9) => Some(Button::Scene(8 - tens)),
        _ => None,
    }
}

fn pad_light(row: usize, column: usize) -> usize {
    (8 - row) * 10 + column + 1
}

fn scene_light(scene: usize) -> usize {
    (8 - scene) * 10 + 9
}

// ----------------------------------------------------------------- lights

/// Red, green and blue, 0 to 127 each.
type Light = [u8; 3];

const OFF: Light = [0; 3];
const DIM_WHITE: Light = [10, 10, 10];
const AMBER: Light = [127, 60, 0];
const GREEN: Light = [0, 110, 20];
const DIM_GREEN: Light = [0, 12, 2];
const RED: Light = [127, 0, 0];
const DIM_RED: Light = [24, 0, 0];
/// How much of its full colour a clip that isn't playing gets.
const DIM: f32 = 0.12;

/// A screen colour as a light. LEDs look much paler than a screen at the
/// same numbers, so the values go through a gamma curve first.
fn light(color: Color32, level: f32) -> Light {
    [color.r(), color.g(), color.b()]
        .map(|value| ((f32::from(value) / 255.0).powf(2.2) * level * 127.0).round() as u8)
}

/// Every light, by its number. Numbers with no light stay off.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Frame([Light; 100]);

impl Frame {
    fn is_light(number: usize) -> bool {
        matches!(number, 11..=99) && number % 10 != 0
    }
}

/// The message that turns `old` into `new`, if anything changed. `None` for
/// `old` sends every light.
fn lights_message(old: Option<&Frame>, new: &Frame) -> Option<Vec<u8>> {
    let mut body = vec![CMD_LIGHTS];
    for (number, light) in new.0.iter().enumerate() {
        if Frame::is_light(number) && old.is_none_or(|old| old.0[number] != *light) {
            body.extend_from_slice(&[RGB, number as u8, light[0], light[1], light[2]]);
        }
    }
    (body.len() > 1).then(|| sysex(&body))
}

// ------------------------------------------------------- the Perform grid

/// One track, as the pads need it.
#[derive(Clone, Copy, Debug)]
pub struct BoardLane {
    pub color: Color32,
    pub playing: Option<usize>,
    pub queued: Option<Queued>,
    /// The clip this track plays in each scene.
    pub picks: [Option<usize>; MAX_CLIPS],
}

/// The Perform grid at this moment.
#[derive(Clone, Debug, Default)]
pub struct Board {
    /// Every track, in Perform view order.
    pub lanes: Vec<BoardLane>,
    pub playing: bool,
    /// The lit half of the blink, in time with the screen's.
    pub blink_on: bool,
}

impl Board {
    fn scene_is_empty(&self, scene: usize) -> bool {
        self.lanes.iter().all(|lane| lane.picks[scene].is_none())
    }

    fn last_first_lane(&self) -> usize {
        self.lanes.len().saturating_sub(PAD_COLUMNS)
    }
}

/// What a press asks the app to do. Lanes are places in [`Board::lanes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Launch { lane: usize, slot: usize },
    StopLane(usize),
    StopAll,
    LaunchScene(usize),
    PlayStop,
}

/// What the Launchpad itself remembers: which tracks it shows, and whether
/// the stop button is held.
#[derive(Clone, Copy, Debug, Default)]
struct Surface {
    first_lane: usize,
    stop_held: bool,
}

impl Surface {
    fn press(&mut self, button: Button, down: bool, board: &Board) -> Option<Command> {
        if button == Button::HoldToStop {
            self.stop_held = down;
            return None;
        }
        if !down {
            return None;
        }
        match button {
            Button::Pad { row, column } => {
                let lane = self.first_lane + column;
                let track = board.lanes.get(lane)?;
                if self.stop_held {
                    return Some(Command::StopLane(lane));
                }
                // An empty pad stops its track, as the scene in that row
                // would.
                Some(match track.picks[row] {
                    Some(slot) => Command::Launch { lane, slot },
                    None => Command::StopLane(lane),
                })
            }
            Button::Scene(scene) => {
                (!board.scene_is_empty(scene)).then_some(Command::LaunchScene(scene))
            }
            Button::Left => {
                self.first_lane = self.first_lane.saturating_sub(1);
                None
            }
            Button::Right => {
                self.first_lane = (self.first_lane + 1).min(board.last_first_lane());
                None
            }
            Button::PlayStop => Some(Command::PlayStop),
            Button::StopAll => Some(Command::StopAll),
            Button::HoldToStop => None,
        }
    }

    fn frame(&self, board: &Board) -> Frame {
        let mut lights = [OFF; 100];
        let shown = board.lanes.iter().skip(self.first_lane).take(PAD_COLUMNS);
        for (column, lane) in shown.enumerate() {
            for (row, pick) in lane.picks.iter().enumerate() {
                lights[pad_light(row, column)] = if self.stop_held {
                    stop_light(lane, board.blink_on)
                } else {
                    pick.map_or(OFF, |slot| clip_light(lane, slot, board.blink_on))
                };
            }
        }
        for scene in 0..MAX_CLIPS {
            let now: Vec<_> = board
                .lanes
                .iter()
                .map(|lane| (lane.playing, lane.picks[scene]))
                .collect();
            lights[scene_light(scene)] = if board.scene_is_empty(scene) {
                OFF
            } else if scene_lit(&now) {
                AMBER
            } else {
                DIM_WHITE
            };
        }
        let mut set = |number: u8, light: Light| lights[usize::from(number)] = light;
        if self.first_lane > 0 {
            set(TOP_LEFT_ARROW, DIM_WHITE);
        }
        if self.first_lane < board.last_first_lane() {
            set(TOP_RIGHT_ARROW, DIM_WHITE);
        }
        set(TOP_SESSION, if board.playing { GREEN } else { DIM_GREEN });
        set(TOP_DRUMS, if self.stop_held { RED } else { DIM_RED });
        set(TOP_USER, DIM_WHITE);
        set(LOGO, OFF);
        Frame(lights)
    }
}

/// A clip's light: bright while playing, dim while not, and blinking while
/// it waits for the bar to start or stop.
fn clip_light(lane: &BoardLane, slot: usize, blink_on: bool) -> Light {
    let is_playing = lane.playing == Some(slot);
    let is_queued = lane.queued == Some(Queued::Clip(slot as u8));
    let stopping = is_playing && lane.queued == Some(Queued::Stop);
    let bright = if is_queued || stopping {
        blink_on
    } else {
        is_playing
    };
    light(lane.color, if bright { 1.0 } else { DIM })
}

/// While the stop button is held, a whole column is red if its track is
/// playing, and blinks once it's about to stop.
fn stop_light(lane: &BoardLane, blink_on: bool) -> Light {
    match (lane.playing, lane.queued) {
        (Some(_), Some(Queued::Stop)) if !blink_on => DIM_RED,
        (Some(_), _) | (None, Some(Queued::Clip(_))) => RED,
        (None, _) => OFF,
    }
}

// ----------------------------------------------------------------- device

/// How well a MIDI port's name fits the Launchpad's port for Programmer mode.
/// The device has two: "LPMiniMK3 MIDI", and "LPMiniMK3 DAW" for Ableton.
/// Linux cuts long names short, so only the first letters are compared.
///
/// Windows can name both ports after the device, whatever they're for: the
/// first gets the bare name and the second "MIDIIN2 (name)" or
/// "MIDIOUT2 (name)". The second is the one we want.
fn port_fit(name: &str) -> Option<u8> {
    if is_launchpad_mini(name) && (name.starts_with("MIDIIN2 (") || name.starts_with("MIDIOUT2 ("))
    {
        Some(3)
    } else if name.contains("LPMiniMK3 MI") {
        Some(2)
    } else if name.contains("LPMiniMK3 DA") {
        None
    } else if is_launchpad_mini(name) {
        Some(1)
    } else {
        None
    }
}

fn is_launchpad_mini(name: &str) -> bool {
    name.contains("LPMiniMK3") || name.contains("Launchpad Mini MK3")
}

/// Whether a port belongs to any Launchpad, including the ports we don't use.
pub fn is_launchpad(name: &str) -> bool {
    name.contains("LPMiniMK3") || name.contains("Launchpad")
}

/// The port of `io` to use, if a Launchpad is plugged in.
fn find_port<IO: midir::MidiIO>(io: &IO) -> Option<IO::Port> {
    io.ports()
        .into_iter()
        .filter_map(|port| Some((port_fit(&io.port_name(&port).ok()?)?, port)))
        .max_by_key(|(fit, _)| *fit)
        .map(|(_, port)| port)
}

struct Link {
    /// Kept for as long as presses should arrive.
    _input: MidiInputConnection<()>,
    output: MidiOutputConnection,
    inbox: Receiver<(Instant, Message)>,
    /// The ports' ids, to notice when they go away.
    ids: (String, String),
    /// The lights as last sent. `None` sends them all again.
    shown: Option<Frame>,
}

impl Link {
    fn open(
        find: &(MidiInput, MidiOutput),
        ctx: &egui::Context,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let (Some(from), Some(to)) = (find_port(&find.0), find_port(&find.1)) else {
            return Ok(None);
        };
        let (sender, inbox) = mpsc::channel();
        let ctx = ctx.clone();
        let input = MidiInput::new("Mononym")?
            .connect(
                &from,
                "Mononym in",
                move |_, bytes, ()| {
                    if let Some(message) = read_message(bytes) {
                        // Only fails while the link is closing.
                        let _ = sender.send((Instant::now(), message));
                        ctx.request_repaint();
                    }
                },
                (),
            )
            .map_err(|err| err.to_string())?;
        let mut output = MidiOutput::new("Mononym")?
            .connect(&to, "Mononym out")
            .map_err(|err| err.to_string())?;
        output.send(&mode_message(true))?;
        Ok(Some(Self {
            _input: input,
            output,
            inbox,
            ids: (from.id(), to.id()),
            shown: None,
        }))
    }

    fn still_there(&self, find: &(MidiInput, MidiOutput)) -> bool {
        find.0.ports().iter().any(|port| port.id() == self.ids.0)
            && find.1.ports().iter().any(|port| port.id() == self.ids.1)
    }
}

impl Drop for Link {
    /// Gives the Launchpad back as it was found.
    fn drop(&mut self) {
        // It may be unplugged already.
        let _ = self.output.send(&mode_message(false));
    }
}

/// The Launchpad, whether or not one is plugged in.
#[derive(Default)]
pub struct Launchpad {
    /// Used only to list ports; `None` where the system has no MIDI.
    find: Option<(MidiInput, MidiOutput)>,
    link: Option<Link>,
    surface: Surface,
    last_scan: Option<Instant>,
}

impl Launchpad {
    pub fn is_connected(&self) -> bool {
        self.link.is_some()
    }

    /// The first of the tracks the pads show, by place in the Perform view.
    pub fn first_lane(&self) -> usize {
        self.surface.first_lane
    }

    /// Notices a Launchpad being plugged in or out. Call it every frame; it
    /// only looks every couple of seconds.
    pub fn scan(&mut self, ctx: &egui::Context) {
        let due = self
            .last_scan
            .map_or(Duration::ZERO, |at| SCAN_EVERY.saturating_sub(at.elapsed()));
        if !due.is_zero() {
            ctx.request_repaint_after(due);
            return;
        }
        self.last_scan = Some(Instant::now());
        ctx.request_repaint_after(SCAN_EVERY);
        if self.find.is_none() {
            self.find = MidiInput::new("Mononym")
                .ok()
                .zip(MidiOutput::new("Mononym").ok());
        }
        let Some(find) = &self.find else {
            return;
        };
        match &mut self.link {
            Some(link) => {
                // Unplugged and plugged back in between two looks, it has the
                // same ports but is back in Live mode, so ask.
                if !link.still_there(find) || link.output.send(&mode_query()).is_err() {
                    self.unplugged();
                }
            }
            // A port that won't open (another app may hold it) is tried
            // again at the next scan.
            None => self.link = Link::open(find, ctx).ok().flatten(),
        }
    }

    /// The presses since last time. Ones that waited too long are left out,
    /// except for letting go of a held button.
    pub fn presses(&mut self) -> Vec<(Button, bool)> {
        let Some(link) = &mut self.link else {
            return Vec::new();
        };
        let mut presses = Vec::new();
        for (at, message) in link.inbox.try_iter() {
            match message {
                Message::Mode { programmer: true } => {}
                Message::Mode { programmer: false } => {
                    // A failed send shows up at the next scan.
                    let _ = link.output.send(&mode_message(true));
                    link.shown = None;
                }
                Message::Button { button, down } => {
                    if is_fresh(button, at.elapsed()) {
                        presses.push((button, down));
                    }
                }
            }
        }
        presses
    }

    pub fn press(&mut self, button: Button, down: bool, board: &Board) -> Option<Command> {
        self.surface.press(button, down, board)
    }

    /// Sends the lights that changed.
    pub fn show(&mut self, board: &Board) {
        // Tracks may have been deleted, or a smaller project opened.
        self.surface.first_lane = self.surface.first_lane.min(board.last_first_lane());
        let Some(link) = &mut self.link else {
            return;
        };
        let frame = self.surface.frame(board);
        if let Some(message) = lights_message(link.shown.as_ref(), &frame) {
            if link.output.send(&message).is_err() {
                self.unplugged();
                return;
            }
            link.shown = Some(frame);
        }
    }

    /// Lets go of the device, putting it back in its normal mode.
    pub fn disconnect(&mut self) {
        self.unplugged();
    }

    fn unplugged(&mut self) {
        self.link = None;
        // Its stop button can't be held any more.
        self.surface.stop_held = false;
    }
}

/// Whether to act on a message that waited this long. The held stop button is
/// always followed, or it could stick.
fn is_fresh(button: Button, waited: Duration) -> bool {
    waited <= STALE || button == Button::HoldToStop
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUE: Color32 = Color32::from_rgb(0x5A, 0xA9, 0xE6);

    fn lane(picks: &[(usize, usize)]) -> BoardLane {
        let mut lane = BoardLane {
            color: BLUE,
            playing: None,
            queued: None,
            picks: [None; MAX_CLIPS],
        };
        for (scene, slot) in picks {
            lane.picks[*scene] = Some(*slot);
        }
        lane
    }

    fn board(lanes: Vec<BoardLane>) -> Board {
        Board {
            lanes,
            playing: true,
            blink_on: true,
        }
    }

    fn pad(row: usize, column: usize) -> Button {
        Button::Pad { row, column }
    }

    fn down(number: u8) -> Option<Message> {
        read_message(&[0x90, number, 127])
    }

    #[test]
    fn every_pad_and_button_is_read() {
        let is = |button| Some(Message::Button { button, down: true });
        assert_eq!(down(81), is(pad(0, 0)), "top left is scene 1, track 1");
        assert_eq!(down(88), is(pad(0, 7)));
        assert_eq!(down(11), is(pad(7, 0)));
        assert_eq!(down(18), is(pad(7, 7)));
        let button = |number| read_message(&[0xB0, number, 127]);
        assert_eq!(button(89), is(Button::Scene(0)));
        assert_eq!(button(19), is(Button::Scene(7)));
        assert_eq!(button(93), is(Button::Left));
        assert_eq!(button(94), is(Button::Right));
        assert_eq!(button(95), is(Button::PlayStop));
        assert_eq!(button(96), is(Button::HoldToStop));
        assert_eq!(button(98), is(Button::StopAll));
        for unused in [0, 9, 10, 20, 90, 91, 92, 97, 99, 127] {
            assert_eq!(button(unused), None, "{unused}");
        }
        for row in 0..8 {
            for column in 0..8 {
                assert_eq!(down(pad_light(row, column) as u8), is(pad(row, column)));
            }
            assert_eq!(button(scene_light(row) as u8), is(Button::Scene(row)));
        }
    }

    #[test]
    fn releases_and_junk_are_not_presses() {
        let up = Some(Message::Button {
            button: pad(0, 0),
            down: false,
        });
        assert_eq!(read_message(&[0x90, 81, 0]), up);
        assert_eq!(read_message(&[0x80, 81, 64]), up);
        for junk in [&[][..], &[0xF8], &[0xD0, 81], &[0xE0, 81, 1], &[0xF0, 1]] {
            assert_eq!(read_message(junk), None);
        }
        let mut surface = Surface::default();
        let board = board(vec![lane(&[(0, 0)])]);
        assert_eq!(surface.press(pad(0, 0), false, &board), None);
    }

    #[test]
    fn the_mode_answer_is_read() {
        assert_eq!(
            read_message(&mode_message(false)),
            Some(Message::Mode { programmer: false })
        );
        assert_eq!(
            read_message(&mode_message(true)),
            Some(Message::Mode { programmer: true })
        );
        assert_eq!(read_message(&mode_query()), None);
    }

    #[test]
    fn a_pad_launches_the_clip_its_scene_picks() {
        let mut surface = Surface::default();
        let board = board(vec![lane(&[(0, 0)]), lane(&[(2, 5)])]);
        assert_eq!(
            surface.press(pad(2, 1), true, &board),
            Some(Command::Launch { lane: 1, slot: 5 })
        );
        assert_eq!(surface.press(pad(0, 4), true, &board), None, "no track");
    }

    #[test]
    fn an_empty_pad_stops_only_its_own_track() {
        let mut surface = Surface::default();
        let mut now = board((0..10).map(|_| lane(&[(0, 0)])).collect());
        let stop = |surface: &mut Surface, now: &Board, down| surface.press(pad(3, 1), down, now);
        assert_eq!(stop(&mut surface, &now, true), Some(Command::StopLane(1)));
        assert_eq!(stop(&mut surface, &now, false), None, "letting go");
        surface.press(Button::Right, true, &now);
        assert_eq!(
            stop(&mut surface, &now, true),
            Some(Command::StopLane(2)),
            "the track shown there after moving along"
        );
        now.lanes.truncate(1);
        surface.first_lane = 0;
        assert_eq!(stop(&mut surface, &now, true), None, "no track");
    }

    #[test]
    fn scene_and_transport_buttons() {
        let mut surface = Surface::default();
        let board = board(vec![lane(&[(1, 0)])]);
        assert_eq!(
            surface.press(Button::Scene(1), true, &board),
            Some(Command::LaunchScene(1))
        );
        assert_eq!(surface.press(Button::Scene(0), true, &board), None, "empty");
        assert_eq!(
            surface.press(Button::PlayStop, true, &board),
            Some(Command::PlayStop)
        );
        assert_eq!(
            surface.press(Button::StopAll, true, &board),
            Some(Command::StopAll)
        );
    }

    #[test]
    fn holding_stop_turns_pads_into_stops_until_let_go() {
        let mut surface = Surface::default();
        let mut playing = lane(&[(0, 0)]);
        playing.playing = Some(0);
        let board = board(vec![playing, lane(&[(0, 0)])]);
        assert_eq!(surface.press(Button::HoldToStop, true, &board), None);
        assert_eq!(
            surface.press(pad(6, 0), true, &board),
            Some(Command::StopLane(0)),
            "any pad in the column, empty ones too"
        );
        let frame = surface.frame(&board);
        for row in 0..8 {
            assert_eq!(frame.0[pad_light(row, 0)], RED);
            assert_eq!(frame.0[pad_light(row, 1)], OFF, "that track is silent");
        }
        surface.press(Button::HoldToStop, false, &board);
        assert_eq!(
            surface.press(pad(0, 0), true, &board),
            Some(Command::Launch { lane: 0, slot: 0 })
        );
    }

    #[test]
    fn arrows_move_one_track_and_stop_at_the_ends() {
        let mut surface = Surface::default();
        let board = board((0..10).map(|n| lane(&[(0, n % 8)])).collect());
        let arrows = |surface: &Surface| {
            let frame = surface.frame(&board);
            [TOP_LEFT_ARROW, TOP_RIGHT_ARROW].map(|n| frame.0[usize::from(n)] != OFF)
        };
        assert_eq!(arrows(&surface), [false, true]);
        surface.press(Button::Left, true, &board);
        assert_eq!(surface.first_lane, 0);
        surface.press(Button::Right, true, &board);
        assert_eq!(arrows(&surface), [true, true]);
        assert_eq!(
            surface.press(pad(0, 7), true, &board),
            Some(Command::Launch { lane: 8, slot: 0 })
        );
        surface.press(Button::Right, true, &board);
        surface.press(Button::Right, true, &board);
        assert_eq!(surface.first_lane, 2);
        assert_eq!(arrows(&surface), [true, false]);
    }

    #[test]
    fn fewer_tracks_bring_the_pads_back_into_range() {
        let mut launchpad = Launchpad::default();
        launchpad.surface.first_lane = 5;
        launchpad.show(&board(vec![lane(&[]); 10]));
        assert_eq!(launchpad.first_lane(), 2);
        launchpad.show(&board(vec![lane(&[]); 3]));
        assert_eq!(launchpad.first_lane(), 0);
    }

    #[test]
    fn clip_lights_follow_what_plays() {
        let bright = light(BLUE, 1.0);
        let dim = light(BLUE, DIM);
        let mut track = lane(&[(0, 0), (1, 1), (2, 0)]);
        track.playing = Some(0);
        let mut now = board(vec![track]);
        let pads = |board: &Board| {
            let frame = Surface::default().frame(board);
            [0, 1, 2, 3].map(|row| frame.0[pad_light(row, 0)])
        };
        assert_eq!(pads(&now), [bright, dim, bright, OFF]);

        now.lanes[0].queued = Some(Queued::Clip(1));
        assert_eq!(pads(&now), [bright, bright, bright, OFF]);
        now.blink_on = false;
        assert_eq!(pads(&now), [bright, dim, bright, OFF]);

        now.lanes[0].queued = Some(Queued::Stop);
        assert_eq!(pads(&now), [dim, dim, dim, OFF]);
        now.blink_on = true;
        assert_eq!(pads(&now), [bright, dim, bright, OFF]);
    }

    #[test]
    fn scene_lights_and_play_light() {
        let mut track = lane(&[(0, 0), (1, 1)]);
        track.playing = Some(1);
        let mut now = board(vec![track]);
        let frame = Surface::default().frame(&now);
        let scenes = [0, 1, 2].map(|scene| frame.0[scene_light(scene)]);
        assert_eq!(scenes, [DIM_WHITE, AMBER, OFF]);
        assert_eq!(frame.0[usize::from(TOP_SESSION)], GREEN);
        now.playing = false;
        let frame = Surface::default().frame(&now);
        assert_eq!(frame.0[usize::from(TOP_SESSION)], DIM_GREEN);
    }

    #[test]
    fn every_track_colour_stays_visible_and_apart_when_dim() {
        let dims = crate::TRACK_COLORS.map(|color| light(color, DIM));
        for (index, dim) in dims.iter().enumerate() {
            assert!(dim.iter().max() >= Some(&5), "{dim:?}");
            assert!(!dims[..index].contains(dim), "{dim:?}");
        }
    }

    #[test]
    fn only_changed_lights_are_sent() {
        let old = Frame([OFF; 100]);
        let mut new = old.clone();
        assert_eq!(lights_message(Some(&old), &new), None);
        new.0[81] = [1, 2, 3];
        assert_eq!(
            lights_message(Some(&old), &new),
            Some(vec![
                0xF0, 0x00, 0x20, 0x29, 0x02, 0x0D, 0x03, 3, 81, 1, 2, 3, 0xF7
            ])
        );
        // All 81 lights fit in the one message the device allows.
        let all = lights_message(None, &new).unwrap();
        assert_eq!(all.len(), 6 + 1 + 81 * 5 + 1);
        assert!(all[1..all.len() - 1].iter().all(|byte| *byte < 0x80));
    }

    #[test]
    fn mode_messages_match_the_manual() {
        assert_eq!(
            mode_message(true),
            [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0D, 0x0E, 1, 0xF7]
        );
        assert_eq!(
            mode_query(),
            [0xF0, 0x00, 0x20, 0x29, 0x02, 0x0D, 0x0E, 0xF7]
        );
    }

    #[test]
    fn old_presses_are_dropped_but_not_the_held_button() {
        let old = STALE + Duration::from_millis(1);
        assert!(is_fresh(pad(0, 0), Duration::ZERO));
        assert!(!is_fresh(pad(0, 0), old));
        assert!(is_fresh(Button::HoldToStop, old));
    }

    #[test]
    fn the_midi_port_is_chosen_over_the_daw_one() {
        let best = |names: &[&str]| {
            names
                .iter()
                .filter_map(|name| Some((port_fit(name)?, *name)))
                .max_by_key(|(fit, _)| *fit)
                .map(|(_, name)| name.to_string())
        };
        let mac = [
            "IAC Driver Bus 1",
            "Launchpad Mini MK3 LPMiniMK3 DAW Out",
            "Launchpad Mini MK3 LPMiniMK3 MIDI Out",
        ];
        assert_eq!(best(&mac).as_deref(), Some(mac[2]));
        let linux = [
            "Launchpad Mini MK3:Launchpad Mini MK3 LPMiniMK3 DA 20:0",
            "Launchpad Mini MK3:Launchpad Mini MK3 LPMiniMK3 MI 20:1",
        ];
        assert_eq!(best(&linux).as_deref(), Some(linux[1]));
        for device in ["LPMiniMK3 MIDI", "LPMiniMK3 DAW", "Launchpad Mini MK3"] {
            for prefix in ["MIDIIN2", "MIDIOUT2"] {
                let second = format!("{prefix} ({device})");
                assert_eq!(best(&[device, &second]).as_deref(), Some(&*second));
                assert_eq!(best(&[&second, device]).as_deref(), Some(&*second));
            }
        }
        assert_eq!(best(&["MIDIIN2 (Launchkey Mini MK3)"]), None);
        assert_eq!(best(&["Launchkey Mini MK3 MIDI Port"]), None);
    }
}
