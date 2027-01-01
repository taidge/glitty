//! Mouse protocols for the active terminal grid. Coordinates are zero-based.
use alacritty_terminal::term::TermMode;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
    None,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Down,
    Up,
    Move,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Event {
    pub button: Button,
    pub action: Action,
    pub column: usize,
    pub row: usize,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct State {
    pub mode: TermMode,
    pub rows: usize,
    pub cols: usize,
    pub offset: usize,
    pub(crate) epoch: u64,
}

impl State {
    pub fn alternate(self) -> bool {
        self.mode.contains(TermMode::ALT_SCREEN)
    }

    pub fn reporting(self) -> bool {
        self.mode.intersects(TermMode::MOUSE_MODE)
    }

    pub fn forwards_wheel(self) -> bool {
        self.offset == 0
            && (self.reporting()
                || self
                    .mode
                    .contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL))
    }

    fn on_grid(self, column: usize, row: usize) -> bool {
        self.offset == 0 && column < self.cols && row < self.rows
    }

    /// Encode one event at a cell in the live viewport. DECSET 1000
    /// tracks clicks, 1002 adds drags, and 1003 adds unbuttoned motion.
    pub fn report(self, event: Event) -> Option<Vec<u8>> {
        let Event {
            button,
            action,
            column,
            row,
            modifiers,
        } = event;
        if !self.reporting() || !self.on_grid(column, row) {
            return None;
        }

        let mut code: u8 = match button {
            Button::Left => 0,
            Button::Middle => 1,
            Button::Right => 2,
            Button::None
                if action == Action::Move && self.mode.contains(TermMode::MOUSE_MOTION) =>
            {
                3
            }
            Button::WheelUp if action == Action::Down => 64,
            Button::WheelDown if action == Action::Down => 65,
            _ => return None,
        };
        if action == Action::Move {
            if !self
                .mode
                .intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION)
            {
                return None;
            }
            code |= 32;
        }
        code |= (u8::from(modifiers.shift) << 2)
            | (u8::from(modifiers.alt) << 3)
            | (u8::from(modifiers.control) << 4);

        if self.mode.contains(TermMode::SGR_MOUSE) {
            let end = if action == Action::Up { 'm' } else { 'M' };
            return Some(format!("\x1b[<{code};{};{}{end}", column + 1, row + 1).into_bytes());
        }

        // Both legacy protocols represent a release as button 3, keeping
        // modifiers. The default protocol sends octets even above 0x7f.
        if action == Action::Up {
            code |= 3;
        }
        let mut bytes = vec![0x1b, b'[', b'M', code + 32];
        for coordinate in [column, row] {
            let value = coordinate.checked_add(33)?;
            if self.mode.contains(TermMode::UTF8_MOUSE) {
                // DECSET 1005 permits at most two UTF-8 bytes per coordinate.
                if value > 0x7ff {
                    return None;
                }
                bytes.extend_from_slice(
                    char::from_u32(value as u32)?
                        .encode_utf8(&mut [0; 4])
                        .as_bytes(),
                );
            } else {
                bytes.push(u8::try_from(value).ok()?);
            }
        }
        Some(bytes)
    }

    /// Positive lines scroll up. A mouse-aware program has priority even
    /// if its selected wire format cannot represent the pointer position.
    pub fn wheel(
        self,
        column: usize,
        row: usize,
        lines: isize,
        modifiers: Modifiers,
    ) -> Option<Vec<u8>> {
        if lines == 0 || !self.on_grid(column, row) {
            return None;
        }
        let count = lines.unsigned_abs().min(100);
        if self.reporting() {
            let event = Event {
                button: if lines > 0 {
                    Button::WheelUp
                } else {
                    Button::WheelDown
                },
                action: Action::Down,
                column,
                row,
                modifiers,
            };
            return Some(self.report(event)?.repeat(count));
        }
        if !self
            .mode
            .contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
        {
            return None;
        }
        let prefix = if self.mode.contains(TermMode::APP_CURSOR) {
            b'O'
        } else {
            b'['
        };
        let direction = if lines > 0 { b'A' } else { b'B' };
        Some([0x1b, prefix, direction].repeat(count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Modifiers = Modifiers {
        shift: true,
        alt: true,
        control: true,
    };
    fn state(mode: TermMode) -> State {
        State {
            mode,
            rows: 300,
            cols: 600,
            offset: 0,
            epoch: 0,
        }
    }

    fn event(button: Button, action: Action) -> Event {
        Event {
            button,
            action,
            column: 4,
            row: 2,
            modifiers: Modifiers::default(),
        }
    }

    #[test]
    fn protocols_gate_clicks_drags_and_motion_independently_of_encoding() {
        let events = [
            event(Button::Left, Action::Down),
            event(Button::Right, Action::Up),
            event(Button::WheelUp, Action::Down),
            event(Button::Middle, Action::Move),
            event(Button::None, Action::Move),
        ];
        for (mode, accepted) in [
            (TermMode::NONE, 0),
            (TermMode::MOUSE_REPORT_CLICK, 3),
            (TermMode::MOUSE_DRAG, 4),
            (TermMode::MOUSE_MOTION, 5),
        ] {
            for encoding in [TermMode::NONE, TermMode::UTF8_MOUSE, TermMode::SGR_MOUSE] {
                let mouse = state(mode | encoding);
                for (index, e) in events.into_iter().enumerate() {
                    assert_eq!(
                        mouse.report(e).is_some(),
                        index < accepted,
                        "{mode:?} {encoding:?} {e:?}"
                    );
                }
            }
        }
        let mouse = state(TermMode::MOUSE_MOTION);
        for (button, action) in [
            (Button::None, Action::Down),
            (Button::None, Action::Up),
            (Button::WheelUp, Action::Up),
            (Button::WheelDown, Action::Up),
            (Button::WheelUp, Action::Move),
            (Button::WheelDown, Action::Move),
        ] {
            assert_eq!(mouse.report(event(button, action)), None);
        }
    }

    #[test]
    fn sgr_keeps_released_button_motion_bit_and_modifiers() {
        let mouse = state(TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE | TermMode::UTF8_MOUSE);
        for (button, action, expected) in [
            (Button::Left, Action::Down, "\x1b[<0;5;3M"),
            (Button::Middle, Action::Up, "\x1b[<1;5;3m"),
            (Button::Right, Action::Up, "\x1b[<2;5;3m"),
            (Button::Middle, Action::Move, "\x1b[<33;5;3M"),
            (Button::None, Action::Move, "\x1b[<35;5;3M"),
        ] {
            assert_eq!(
                mouse.report(event(button, action)).unwrap(),
                expected.as_bytes()
            );
        }
        let e = Event {
            column: 599,
            row: 299,
            modifiers: ALL,
            ..event(Button::Right, Action::Move)
        };
        assert_eq!(mouse.report(e).unwrap(), b"\x1b[<62;600;300M");
        for (modifiers, expected) in [
            (
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
                "\x1b[<4;5;3m",
            ),
            (
                Modifiers {
                    alt: true,
                    ..Default::default()
                },
                "\x1b[<8;5;3m",
            ),
            (
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                "\x1b[<16;5;3m",
            ),
        ] {
            let e = Event {
                modifiers,
                ..event(Button::Left, Action::Up)
            };
            assert_eq!(mouse.report(e).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn legacy_coordinates_are_raw_bytes_unless_utf8_was_requested() {
        let mouse = state(TermMode::MOUSE_DRAG);
        let e = Event {
            column: 95,
            row: 222,
            ..event(Button::Left, Action::Down)
        };
        assert_eq!(mouse.report(e).unwrap(), b"\x1b[M \x80\xff");
        assert_eq!(mouse.report(Event { column: 223, ..e }), None);
        assert_eq!(mouse.report(Event { row: 223, ..e }), None);
        for button in [Button::Left, Button::Middle, Button::Right] {
            let release = Event {
                column: 0,
                row: 0,
                modifiers: ALL,
                ..event(button, Action::Up)
            };
            assert_eq!(mouse.report(release).unwrap(), b"\x1b[M?!!");
        }
        let utf8 = State {
            mode: mouse.mode | TermMode::UTF8_MOUSE,
            rows: 2016,
            cols: usize::MAX,
            ..mouse
        };
        assert_eq!(utf8.report(e).unwrap(), b"\x1b[M \xc2\x80\xc3\xbf");
        let edge = Event {
            column: 94,
            row: 2014,
            ..e
        };
        assert_eq!(utf8.report(edge).unwrap(), b"\x1b[M \x7f\xdf\xbf");
        assert_eq!(utf8.report(Event { row: 2015, ..e }), None);
        assert_eq!(
            utf8.report(Event {
                column: usize::MAX - 1,
                ..e
            }),
            None
        );
    }

    #[test]
    fn wheel_batching_caps_extremes_and_never_changes_protocol_on_encoding_failure() {
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        let mouse = state(alt | TermMode::MOUSE_REPORT_CLICK);
        assert_eq!(mouse.wheel(0, 0, 2, ALL).unwrap(), b"\x1b[M|!!".repeat(2));
        assert_eq!(mouse.wheel(223, 0, -1, ALL), None);
        let sgr = state(mouse.mode | TermMode::SGR_MOUSE);
        assert_eq!(
            sgr.wheel(4, 2, -3, ALL).unwrap(),
            b"\x1b[<93;5;3M".repeat(3)
        );
        assert_eq!(
            sgr.wheel(0, 0, isize::MIN, Default::default()).unwrap(),
            b"\x1b[<65;1;1M".repeat(100)
        );
        assert_eq!(state(alt).wheel(0, 0, 2, ALL).unwrap(), b"\x1b[A".repeat(2));
        assert_eq!(
            state(alt | TermMode::APP_CURSOR)
                .wheel(0, 0, -1, ALL)
                .unwrap(),
            b"\x1bOB"
        );
        assert_eq!(
            state(alt | TermMode::APP_CURSOR)
                .wheel(0, 0, isize::MAX, ALL)
                .unwrap(),
            b"\x1bOA".repeat(100)
        );
        for mode in [
            TermMode::NONE,
            TermMode::ALT_SCREEN,
            TermMode::ALTERNATE_SCROLL,
        ] {
            assert_eq!(state(mode).wheel(0, 0, 1, ALL), None);
        }
    }

    #[test]
    fn viewport_and_scrollback_restrictions_also_apply_to_alternate_scrolling() {
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        for mode in [alt, alt | TermMode::MOUSE_MOTION | TermMode::SGR_MOUSE] {
            let mouse = state(mode);
            for (column, row) in [(600, 0), (0, 300), (usize::MAX, usize::MAX)] {
                assert_eq!(mouse.wheel(column, row, 1, ALL), None);
                assert_eq!(
                    mouse.report(Event {
                        column,
                        row,
                        ..event(Button::Left, Action::Down)
                    }),
                    None
                );
            }
            let scrolled = State { offset: 1, ..mouse };
            assert_eq!(scrolled.wheel(0, 0, -1, ALL), None);
            assert_eq!(scrolled.report(event(Button::None, Action::Move)), None);
            assert_eq!(mouse.wheel(0, 0, 0, ALL), None);
        }
    }
}
