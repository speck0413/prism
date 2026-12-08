//! The type-ahead popup of the plan answer box: what it offers, which key does what, and when it
//! opens again. No drawing here, so the rules are tested without a window.

/// What the popup offers: the next number on an empty line, or the replies after "N.".
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Next(u32),
    Respond,
}

/// Where the offer applies: the start of the line being typed, and what it offers there.
pub type Spot = (usize, Kind);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Up,
    Down,
    Tab,
    Enter,
    Escape,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Out {
    /// The key is not the popup's: the box handles it as usual.
    Pass,
    /// The popup used the key (moved, closed).
    Used,
    /// Take this entry.
    Accept(usize),
    /// Enter with no popup: send the answer.
    Send,
}

#[derive(Default)]
pub struct Popup {
    pub sel: usize,
    spot: Option<Spot>,
    /// Escape closed the popup at this spot; it stays closed until the spot changes.
    closed_at: Option<Spot>,
}

impl Popup {
    /// Tell the popup what applies now (`None`: nothing). A new spot starts at the first entry.
    pub fn sync(&mut self, now: Option<Spot>) {
        if now != self.spot {
            self.sel = 0;
            self.spot = now;
        }
        if now.is_none() {
            self.closed_at = None;
        }
    }

    pub fn open(&self) -> bool {
        self.spot.is_some() && self.spot != self.closed_at
    }

    pub fn len(&self) -> usize {
        match self.spot {
            Some((_, Kind::Respond)) => 3,
            Some(_) => 1,
            None => 0,
        }
    }

    /// A key pressed in the box. `enter_sends`: Enter sends even with the popup open (the box is
    /// empty, so there is nothing to take).
    pub fn key(&mut self, key: Key, enter_sends: bool) -> Out {
        if !self.open() {
            return match key {
                Key::Enter => Out::Send,
                _ => Out::Pass,
            };
        }
        let n = self.len();
        match key {
            Key::Down => {
                self.sel = (self.sel + 1) % n;
                Out::Used
            }
            Key::Up => {
                self.sel = (self.sel + n - 1) % n;
                Out::Used
            }
            Key::Tab => Out::Accept(self.sel),
            Key::Enter if enter_sends => Out::Send,
            Key::Enter => Out::Accept(self.sel),
            Key::Escape => {
                self.closed_at = self.spot;
                Out::Used
            }
        }
    }

    /// An entry was taken: the next offer starts at the first entry.
    pub fn taken(&mut self) {
        self.sel = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Spot = (0, Kind::Respond);

    #[test]
    fn opens_on_a_trigger_and_not_without_one() {
        let mut p = Popup::default();
        p.sync(None);
        assert!(!p.open());
        p.sync(Some(R));
        assert!(p.open());
        assert_eq!(p.len(), 3);
        p.sync(Some((0, Kind::Next(2))));
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn up_and_down_wrap_and_do_not_leave_the_popup() {
        let mut p = Popup::default();
        p.sync(Some(R));
        assert_eq!(p.key(Key::Down, false), Out::Used);
        assert_eq!(p.sel, 1);
        p.key(Key::Down, false);
        p.key(Key::Down, false);
        assert_eq!(p.sel, 0);
        p.key(Key::Up, false);
        assert_eq!(p.sel, 2);
    }

    #[test]
    fn tab_and_enter_accept_the_marked_entry() {
        let mut p = Popup::default();
        p.sync(Some(R));
        p.key(Key::Down, false);
        assert_eq!(p.key(Key::Tab, false), Out::Accept(1));
        assert_eq!(p.key(Key::Enter, false), Out::Accept(1));
        p.taken();
        assert_eq!(p.sel, 0);
    }

    #[test]
    fn escape_closes_until_the_next_trigger() {
        let mut p = Popup::default();
        p.sync(Some(R));
        assert_eq!(p.key(Key::Escape, false), Out::Used);
        assert!(!p.open());
        // Typing on the same line keeps the same spot: still closed.
        p.sync(Some(R));
        assert!(!p.open());
        // Closed: Tab and Escape pass, Enter sends.
        assert_eq!(p.key(Key::Tab, false), Out::Pass);
        assert_eq!(p.key(Key::Escape, false), Out::Pass);
        assert_eq!(p.key(Key::Enter, false), Out::Send);
        // A new line (new spot) opens it again.
        p.sync(Some((9, Kind::Next(3))));
        assert!(p.open());
        assert_eq!(p.sel, 0);
    }

    #[test]
    fn own_words_hide_it_and_the_next_dot_reopens_it() {
        let mut p = Popup::default();
        p.sync(Some(R));
        p.key(Key::Escape, false);
        p.sync(None); // the person typed their own words
        assert!(!p.open());
        p.sync(Some(R)); // and later "N." again on that line
        assert!(p.open());
    }

    #[test]
    fn enter_sends_when_closed_or_when_the_box_is_empty() {
        let mut p = Popup::default();
        p.sync(None);
        assert_eq!(p.key(Key::Enter, false), Out::Send);
        p.sync(Some((0, Kind::Next(1))));
        assert_eq!(p.key(Key::Enter, false), Out::Accept(0));
        assert_eq!(p.key(Key::Enter, true), Out::Send);
    }

    #[test]
    fn a_new_spot_resets_the_choice() {
        let mut p = Popup::default();
        p.sync(Some(R));
        p.key(Key::Down, false);
        p.sync(Some((20, Kind::Respond)));
        assert_eq!(p.sel, 0);
    }
}
