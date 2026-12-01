//! Text a station sends, kept in room held from the start.

/// A text slot filled without allocating: its room is set when the receiver is built.
#[derive(Debug)]
pub struct Kept {
    text: String,
    heard: bool,
}

impl Kept {
    pub fn holding(bytes: usize) -> Self {
        Self {
            text: String::with_capacity(bytes),
            heard: false,
        }
    }

    pub fn as_deref(&self) -> Option<&str> {
        self.heard.then_some(self.text.as_str())
    }

    pub fn owned(&self) -> Option<String> {
        self.as_deref().map(str::to_owned)
    }

    pub fn forget(&mut self) {
        self.text.clear();
        self.heard = false;
    }

    pub fn set(&mut self, chars: impl IntoIterator<Item = char>) {
        self.text.clear();
        self.text.extend(chars);
        self.heard = true;
    }

    pub fn set_str(&mut self, text: &str) {
        self.text.clear();
        self.text.push_str(text);
        self.heard = true;
    }

    pub fn push_str(&mut self, text: &str) {
        self.text.push_str(text);
    }

    /// Drops the padding a fixed-length field ends in.
    pub fn trim_padding(&mut self) {
        let kept = self.text.trim_end_matches(['\0', ' ']).len();
        self.text.truncate(kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_says_nothing_until_set() {
        let mut slot = Kept::holding(8);
        assert_eq!(slot.as_deref(), None);
        slot.set("KUT  \0".chars());
        slot.trim_padding();
        slot.push_str("-FM");
        assert_eq!(slot.as_deref(), Some("KUT-FM"));
        slot.forget();
        assert_eq!(slot.owned(), None);
    }

    #[test]
    fn text_within_its_room_never_moves() {
        let mut slot = Kept::holding(16);
        let room = slot.text.as_ptr();
        slot.set_str("Rust Rocks");
        slot.set("WXYZ".chars());
        assert_eq!(slot.text.as_ptr(), room);
    }
}
