#![allow(dead_code)]
use std::path::PathBuf;

use crate::data::metadata::TrackMetadata;
use crate::data::track::TrackRef;

/// Repeat mode for the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum RepeatMode {
    #[default]
    Off,
    Track,
    Queue,
}

impl RepeatMode {
    pub fn next(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::Track,
            RepeatMode::Track => RepeatMode::Queue,
            RepeatMode::Queue => RepeatMode::Off,
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            RepeatMode::Off => "Repeat: Off",
            RepeatMode::Track => "Repeat: Track",
            RepeatMode::Queue => "Repeat: Queue",
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            RepeatMode::Off => "",
            RepeatMode::Track => "🔂",
            RepeatMode::Queue => "🔁",
        }
    }
}

/// A visual item for folder-grouped queue rendering.
#[derive(Debug, Clone)]
pub enum QueueVisualItem {
    Header { name: String },
    Separator,
    Track { entry_idx: usize },
}

/// The queue as the queue panel lists it, rebuilt only when the queue changes,
/// so drawing a frame does not walk the whole queue.
#[derive(Debug, Clone, Default)]
pub struct QueueView {
    pub show_folders: bool,
    pub items: Vec<QueueVisualItem>,
    /// The row in `items` of each entry
    pub row_of: Vec<usize>,
    /// The play-order position of each entry
    pub play_pos: Vec<usize>,
    /// Seconds of the tracks before each play-order position (one more value than tracks)
    pub secs_before: Vec<u64>,
}

/// A single entry in the playlist / queue.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PlaylistEntry {
    pub id: TrackRef,
    pub metadata: TrackMetadata,
}

impl PlaylistEntry {
    pub fn new(id: impl Into<TrackRef>, metadata: TrackMetadata) -> Self {
        Self {
            id: id.into(),
            metadata,
        }
    }

    pub fn path(&self) -> Option<&std::path::Path> {
        self.id.local_path()
    }
}

/// The playlist / queue manager.
#[derive(Debug, Clone)]
pub struct Playlist {
    pub entries: Vec<PlaylistEntry>,
    pub current: usize, // Index in play_order
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub play_order: Vec<usize>,
    pub cached_visual_items: std::cell::RefCell<Option<QueueView>>,
    pub entry_ids: std::collections::HashSet<TrackRef>,
}

impl Default for Playlist {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            current: 0,
            repeat: RepeatMode::Off,
            shuffle: false,
            play_order: Vec::new(),
            cached_visual_items: std::cell::RefCell::new(None),
            entry_ids: std::collections::HashSet::new(),
        }
    }
}

struct Xorshift {
    state: u32,
}

impl Xorshift {
    fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 1 } else { seed },
        }
    }

    fn next(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    fn gen_range(&mut self, limit: usize) -> usize {
        if limit == 0 {
            return 0;
        }
        (self.next() as usize) % limit
    }
}

impl Playlist {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn current_real_index(&self) -> Option<usize> {
        if self.play_order.is_empty() || self.current >= self.play_order.len() {
            None
        } else {
            Some(self.play_order[self.current])
        }
    }

    pub fn add(&mut self, id: impl Into<TrackRef>, metadata: TrackMetadata) {
        *self.cached_visual_items.borrow_mut() = None;
        let new_idx = self.entries.len();
        let id = id.into();
        self.entry_ids.insert(id.clone());
        self.entries.push(PlaylistEntry { id, metadata });
        self.play_order.push(new_idx);

        // With shuffle on, slot the new entry at a random spot after the cursor (keeps history).
        if self.shuffle && self.play_order.len() > 1 {
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u32)
                .unwrap_or(12345)
                .wrapping_add(new_idx as u32);
            let mut rng = Xorshift::new(seed);
            self.play_order.pop();
            let first = (self.current + 1).min(self.play_order.len());
            let at = first + rng.gen_range(self.play_order.len() - first + 1);
            self.play_order.insert(at, new_idx);
        }
    }

    /// Remove an entry. Returns true when it was the playing track and no track
    /// follows it (the queue is over), so the caller should stop instead of playing.
    pub fn remove(&mut self, idx: usize) -> bool {
        *self.cached_visual_items.borrow_mut() = None;
        let mut queue_over = false;
        if idx < self.entries.len() {
            let playing_real = self.current_real_index();
            let removed = self.entries.remove(idx);
            self.entry_ids.remove(&removed.id);

            // Rebuild play_order
            let mut new_order = Vec::new();
            for &o in &self.play_order {
                if o == idx {
                    continue;
                } else if o > idx {
                    new_order.push(o - 1);
                } else {
                    new_order.push(o);
                }
            }
            self.play_order = new_order;

            // Keep the playing entry; if it was the one removed, stay at the same
            // play-order position (the next track slides in).
            self.current = match playing_real {
                Some(real_idx) if real_idx != idx => {
                    let target_real = if real_idx > idx {
                        real_idx - 1
                    } else {
                        real_idx
                    };
                    self.play_order
                        .iter()
                        .position(|&o| o == target_real)
                        .unwrap_or(0)
                }
                Some(_) => self.current,
                None => 0,
            };

            if self.current >= self.play_order.len() && !self.play_order.is_empty() {
                if playing_real == Some(idx) && self.repeat != RepeatMode::Queue {
                    queue_over = true;
                    self.current = self.play_order.len() - 1;
                } else {
                    self.current = 0;
                }
            }
        }
        queue_over
    }

    pub fn clear(&mut self) {
        *self.cached_visual_items.borrow_mut() = None;
        self.entries.clear();
        self.play_order.clear();
        self.current = 0;
        self.entry_ids.clear();
    }

    pub fn current_entry(&self) -> Option<&PlaylistEntry> {
        self.current_real_index()
            .and_then(|idx| self.entries.get(idx))
    }

    pub fn peek_next_entry(&self) -> Option<&PlaylistEntry> {
        if self.play_order.is_empty() {
            return None;
        }
        let next_pos = match self.repeat {
            RepeatMode::Track => Some(self.current),
            RepeatMode::Queue => Some((self.current + 1) % self.play_order.len()),
            RepeatMode::Off => {
                if self.current + 1 < self.play_order.len() {
                    Some(self.current + 1)
                } else {
                    None
                }
            }
        };
        next_pos
            .and_then(|pos| self.play_order.get(pos))
            .and_then(|&real_idx| self.entries.get(real_idx))
    }

    pub fn can_go_next(&self) -> bool {
        if self.play_order.is_empty() {
            return false;
        }

        match self.repeat {
            RepeatMode::Track | RepeatMode::Queue => true,
            RepeatMode::Off => self.current + 1 < self.play_order.len(),
        }
    }

    pub fn can_go_previous(&self) -> bool {
        if self.play_order.is_empty() {
            return false;
        }

        match self.repeat {
            RepeatMode::Track | RepeatMode::Queue => true,
            RepeatMode::Off => self.current > 0,
        }
    }

    pub fn advance_track(&mut self) -> bool {
        if self.play_order.is_empty() {
            return false;
        }
        match self.repeat {
            RepeatMode::Track => true,
            RepeatMode::Queue => {
                self.current = (self.current + 1) % self.play_order.len();
                true
            }
            RepeatMode::Off => {
                if self.current + 1 < self.play_order.len() {
                    self.current += 1;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Manual "next": like `advance_track` but Repeat Track moves on like Repeat Queue.
    pub fn skip_next(&mut self) -> bool {
        let repeat = self.repeat;
        if repeat == RepeatMode::Track {
            self.repeat = RepeatMode::Queue;
        }
        let moved = self.advance_track();
        self.repeat = repeat;
        moved
    }

    /// Manual "previous": Repeat Track moves back like Repeat Queue.
    pub fn skip_prev(&mut self) -> bool {
        let repeat = self.repeat;
        if repeat == RepeatMode::Track {
            self.repeat = RepeatMode::Queue;
        }
        let moved = self.prev();
        self.repeat = repeat;
        moved
    }

    pub fn prev(&mut self) -> bool {
        if self.play_order.is_empty() {
            return false;
        }
        match self.repeat {
            RepeatMode::Track => true,
            RepeatMode::Queue => {
                if self.current == 0 {
                    self.current = self.play_order.len() - 1;
                } else {
                    self.current -= 1;
                }
                true
            }
            RepeatMode::Off => {
                if self.current > 0 {
                    self.current -= 1;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Move entry `idx` one place earlier in the play order (the order the queue lists).
    pub fn move_up(&mut self, idx: usize) {
        self.swap_in_play_order(idx, false);
    }

    /// Move entry `idx` one place later in the play order.
    pub fn move_down(&mut self, idx: usize) {
        self.swap_in_play_order(idx, true);
    }

    fn swap_in_play_order(&mut self, idx: usize, later: bool) {
        let Some(pos) = self.play_order.iter().position(|&o| o == idx) else {
            return;
        };
        let other = if later { pos + 1 } else { pos.wrapping_sub(1) };
        if other >= self.play_order.len() {
            return;
        }
        *self.cached_visual_items.borrow_mut() = None;
        self.play_order.swap(pos, other);
        if self.current == pos {
            self.current = other;
        } else if self.current == other {
            self.current = pos;
        }
    }

    /// The entry listed one row before (or after) entry `idx` in the play order.
    pub fn neighbor_in_play_order(&self, idx: usize, later: bool) -> usize {
        let Some(pos) = self.play_order.iter().position(|&o| o == idx) else {
            return idx;
        };
        let other = if later { pos + 1 } else { pos.wrapping_sub(1) };
        self.play_order.get(other).copied().unwrap_or(idx)
    }

    pub fn set_shuffle(&mut self, shuffle: bool) {
        *self.cached_visual_items.borrow_mut() = None;
        self.shuffle = shuffle;
        if self.entries.is_empty() {
            self.play_order.clear();
            return;
        }

        let current_real = self.current_real_index().unwrap_or(0);

        if shuffle {
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(12345);
            let mut rng = Xorshift::new(seed);

            let mut others: Vec<usize> = (0..self.entries.len())
                .filter(|&i| i != current_real)
                .collect();

            if !others.is_empty() {
                for i in (1..others.len()).rev() {
                    let j = rng.gen_range(i + 1);
                    others.swap(i, j);
                }
            }

            let mut new_order = vec![current_real];
            new_order.extend(others);
            self.play_order = new_order;
            self.current = 0;
        } else {
            self.play_order = (0..self.entries.len()).collect();
            self.current = current_real;
        }
    }

    /// The queue panel's rows and lookups, from the cache when the queue is unchanged.
    pub fn queue_view(&self, show_folders: bool) -> std::cell::Ref<'_, QueueView> {
        let is_cached = self
            .cached_visual_items
            .borrow()
            .as_ref()
            .is_some_and(|view| view.show_folders == show_folders);
        if !is_cached {
            *self.cached_visual_items.borrow_mut() = Some(self.build_queue_view(show_folders));
        }
        std::cell::Ref::map(self.cached_visual_items.borrow(), |view| {
            view.as_ref().expect("filled above")
        })
    }

    fn build_queue_view(&self, show_folders: bool) -> QueueView {
        let n = self.entries.len();
        let mut view = QueueView {
            show_folders,
            row_of: vec![0; n],
            play_pos: vec![usize::MAX; n],
            secs_before: vec![0],
            ..QueueView::default()
        };
        let mut prev_parent: Option<&std::path::Path> = None;
        // Listed in play order: what plays next follows the current track.
        for (pos, &idx) in self.play_order.iter().enumerate() {
            let Some(entry) = self.entries.get(idx) else {
                continue;
            };
            if show_folders {
                let parent = entry.id.local_path().and_then(|p| p.parent());
                if parent.is_none() || parent != prev_parent {
                    if prev_parent.is_some() {
                        view.items.push(QueueVisualItem::Separator);
                    }
                    if let Some(p) = parent {
                        let name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("Unknown")
                            .to_string();
                        view.items.push(QueueVisualItem::Header { name });
                    }
                    prev_parent = parent;
                }
            }
            view.row_of[idx] = view.items.len();
            view.play_pos[idx] = pos;
            let secs = entry.metadata.duration.map_or(0, |d| d.as_secs());
            view.secs_before
                .push(view.secs_before.last().copied().unwrap_or(0) + secs);
            view.items.push(QueueVisualItem::Track { entry_idx: idx });
        }
        view
    }

    pub fn get_visual_items(&self, show_folders: bool) -> std::cell::Ref<'_, [QueueVisualItem]> {
        std::cell::Ref::map(self.queue_view(show_folders), |view| &view.items[..])
    }

    pub fn ids(&self) -> Vec<TrackRef> {
        self.entries.iter().map(|e| e.id.clone()).collect()
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter_map(|e| e.id.local_path().map(|p| p.to_path_buf()))
            .collect()
    }

    /// Insert a track immediately after the current playing position in play_order.
    pub fn play_next(&mut self, id: impl Into<TrackRef>, metadata: TrackMetadata) {
        *self.cached_visual_items.borrow_mut() = None;
        let new_real_idx = self.entries.len();
        let id = id.into();
        self.entry_ids.insert(id.clone());
        self.entries.push(PlaylistEntry { id, metadata });

        // Insert into play_order right after the current cursor
        let insert_at = (self.current + 1).min(self.play_order.len());
        self.play_order.insert(insert_at, new_real_idx);
    }
}

/// Sort tracks consistently by album: disc number, then track number, then filename.
pub fn sort_tracks_by_album(tracks: &mut [(TrackRef, TrackMetadata)]) {
    tracks.sort_by(|(id_a, meta_a), (id_b, meta_b)| {
        let disc_a = meta_a.disc_number.unwrap_or(1);
        let disc_b = meta_b.disc_number.unwrap_or(1);

        let track_a = meta_a.track_number.unwrap_or(u32::MAX);
        let track_b = meta_b.track_number.unwrap_or(u32::MAX);

        disc_a
            .cmp(&disc_b)
            .then(track_a.cmp(&track_b))
            .then_with(|| {
                let name_a = id_a.local_path().and_then(|p| p.file_name());
                let name_b = id_b.local_path().and_then(|p| p.file_name());
                name_a.cmp(&name_b)
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_track(playlist: &mut Playlist, name: &str) {
        playlist.add(PathBuf::from(name), TrackMetadata::default());
    }

    fn listed_entries(playlist: &Playlist) -> Vec<usize> {
        playlist
            .get_visual_items(false)
            .iter()
            .filter_map(|item| match item {
                QueueVisualItem::Track { entry_idx, .. } => Some(*entry_idx),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn removing_the_playing_last_track_ends_the_queue_unless_repeating_it() {
        let build = |repeat| {
            let mut playlist = Playlist::new();
            for name in ["a.mp3", "b.mp3", "c.mp3"] {
                add_track(&mut playlist, name);
            }
            playlist.repeat = repeat;
            playlist.current = 2;
            playlist
        };

        let mut off = build(RepeatMode::Off);
        assert!(off.remove(2), "nothing follows the removed playing track");
        assert_eq!(off.len(), 2);

        let mut queue = build(RepeatMode::Queue);
        assert!(!queue.remove(2), "repeat queue wraps to the first track");
        assert_eq!(queue.current_real_index(), Some(0));

        let mut middle = build(RepeatMode::Off);
        middle.current = 1;
        assert!(!middle.remove(1), "the next track slides in");
        assert_eq!(middle.current_real_index(), Some(1));

        let mut other = build(RepeatMode::Off);
        assert!(!other.remove(0), "removing another track keeps playing");
        assert_eq!(other.current_real_index(), Some(1));
    }

    #[test]
    fn queue_lists_play_next_right_after_current() {
        let mut playlist = Playlist::new();
        for name in ["a.mp3", "b.mp3", "c.mp3"] {
            add_track(&mut playlist, name);
        }
        playlist.play_next(PathBuf::from("n.mp3"), TrackMetadata::default());
        assert_eq!(listed_entries(&playlist), vec![0, 3, 1, 2]);
        assert_eq!(playlist.neighbor_in_play_order(0, true), 3);
        assert_eq!(playlist.neighbor_in_play_order(2, true), 2);
    }

    #[test]
    fn move_down_swaps_in_play_order_and_keeps_playing_track() {
        let mut playlist = Playlist::new();
        for name in ["a.mp3", "b.mp3", "c.mp3"] {
            add_track(&mut playlist, name);
        }
        playlist.current = 1;
        playlist.move_down(1);
        assert_eq!(listed_entries(&playlist), vec![0, 2, 1]);
        assert_eq!(playlist.current_real_index(), Some(1));
        playlist.move_up(1);
        assert_eq!(listed_entries(&playlist), vec![0, 1, 2]);
        assert_eq!(playlist.current_real_index(), Some(1));
    }

    #[test]
    fn navigation_capabilities_single_track_no_repeat() {
        let mut playlist = Playlist::new();
        add_track(&mut playlist, "one.mp3");
        playlist.current = 0;
        playlist.repeat = RepeatMode::Off;
        assert!(!playlist.can_go_next());
        assert!(!playlist.can_go_previous());
    }

    #[test]
    fn navigation_capabilities_follow_play_order_and_repeat() {
        let mut playlist = Playlist::new();
        assert!(!playlist.can_go_next());
        assert!(!playlist.can_go_previous());

        add_track(&mut playlist, "one.mp3");
        add_track(&mut playlist, "two.mp3");

        playlist.current = 0;
        assert!(playlist.can_go_next());
        assert!(!playlist.can_go_previous());

        playlist.current = 1;
        assert!(!playlist.can_go_next());
        assert!(playlist.can_go_previous());

        playlist.repeat = RepeatMode::Queue;
        assert!(playlist.can_go_next());
        assert!(playlist.can_go_previous());

        playlist.repeat = RepeatMode::Track;
        assert!(playlist.can_go_next());
        assert!(playlist.can_go_previous());
    }

    #[test]
    fn remove_playing_entry_keeps_position_not_previous() {
        let mut p = Playlist::new();
        for n in ["a", "b", "c"] {
            add_track(&mut p, n);
        }
        p.current = 1;
        p.remove(1);
        assert_eq!(
            p.current_entry().unwrap().id,
            TrackRef::Local(PathBuf::from("c"))
        );
        p.remove(1);
        assert_eq!(
            p.current_entry().unwrap().id,
            TrackRef::Local(PathBuf::from("a"))
        );
    }

    #[test]
    fn shuffle_add_keeps_history_and_cursor() {
        let mut p = Playlist::new();
        for n in ["a", "b", "c", "d"] {
            add_track(&mut p, n);
        }
        p.set_shuffle(true);
        let before = p.play_order.clone();
        add_track(&mut p, "e");
        assert_eq!(p.current, 0);
        assert_eq!(p.play_order.len(), 5);
        assert_eq!(p.play_order[0], before[0]);
        let rest: Vec<_> = p.play_order.iter().copied().filter(|&i| i != 4).collect();
        assert_eq!(rest, before);
        assert!(p.play_order.contains(&4));
    }

    #[test]
    fn skip_next_and_prev_move_under_repeat_track() {
        let mut p = Playlist::new();
        for n in ["a", "b", "c"] {
            add_track(&mut p, n);
        }
        p.repeat = RepeatMode::Track;
        p.current = 1;
        assert!(p.skip_next());
        assert_eq!(p.current, 2);
        assert!(p.skip_prev());
        assert_eq!(p.current, 1);
        assert_eq!(p.repeat, RepeatMode::Track);
        assert!(p.advance_track());
        assert_eq!(p.current, 1);
    }

    #[test]
    fn test_remove_cleans_entry_ids() {
        let mut playlist = Playlist::new();
        add_track(&mut playlist, "track1.mp3");
        let id = TrackRef::Local(PathBuf::from("track1.mp3"));
        assert!(playlist.entry_ids.contains(&id));
        playlist.remove(0);
        assert!(!playlist.entry_ids.contains(&id));
        assert!(playlist.is_empty());
    }

    #[test]
    fn test_play_next_inserts_after_current() {
        let mut playlist = Playlist::new();
        add_track(&mut playlist, "track1.mp3");
        add_track(&mut playlist, "track2.mp3");
        playlist.current = 0; // playing track1 (real idx 0)

        playlist.play_next(PathBuf::from("track_next.mp3"), TrackMetadata::default());
        // entries has [track1, track2, track_next]
        // play_order should have track_next (real idx 2) right after current (0): [0, 2, 1]
        assert_eq!(playlist.play_order, vec![0, 2, 1]);
    }

    #[test]
    fn queue_view_sums_durations_and_maps_rows() {
        let mut playlist = Playlist::new();
        let m1 = TrackMetadata {
            duration: Some(std::time::Duration::from_secs(125)),
            ..Default::default()
        };
        let m2 = TrackMetadata {
            duration: Some(std::time::Duration::from_secs(75)),
            ..Default::default()
        };

        playlist.add(PathBuf::from("t1.mp3"), m1);
        playlist.add(PathBuf::from("t2.mp3"), m2);

        // Seconds before each play-order position, and the whole queue's at the end
        assert_eq!(playlist.queue_view(false).secs_before, vec![0, 125, 200]);
        playlist.play_next(PathBuf::from("t0.mp3"), TrackMetadata::default());
        let view = playlist.queue_view(true);
        assert_eq!(view.secs_before.last(), Some(&200));
        // Each entry's row and play position match the listed order
        for (row, item) in view.items.iter().enumerate() {
            if let QueueVisualItem::Track { entry_idx } = item {
                assert_eq!(view.row_of[*entry_idx], row);
                assert_eq!(playlist.play_order[view.play_pos[*entry_idx]], *entry_idx);
            }
        }
    }

    #[test]
    fn test_sort_tracks_by_album() {
        let mut t1 = (
            TrackRef::Local(PathBuf::from("b.mp3")),
            TrackMetadata::default(),
        );
        t1.1.disc_number = Some(1);
        t1.1.track_number = Some(2);

        let mut t2 = (
            TrackRef::Local(PathBuf::from("a.mp3")),
            TrackMetadata::default(),
        );
        t2.1.disc_number = Some(1);
        t2.1.track_number = Some(1);

        let mut t3 = (
            TrackRef::Local(PathBuf::from("c.mp3")),
            TrackMetadata::default(),
        );
        t3.1.disc_number = Some(2);
        t3.1.track_number = Some(1);

        let mut tracks = vec![t1, t3, t2];
        sort_tracks_by_album(&mut tracks);

        assert_eq!(tracks[0].0, TrackRef::Local(PathBuf::from("a.mp3")));
        assert_eq!(tracks[1].0, TrackRef::Local(PathBuf::from("b.mp3")));
        assert_eq!(tracks[2].0, TrackRef::Local(PathBuf::from("c.mp3")));
    }
}
