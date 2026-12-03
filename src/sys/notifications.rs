//! Desktop notifications for mixed.
//!
//! Sends native desktop notifications on track changes via D-Bus (`org.freedesktop.Notifications`).

/// Notification text is markup for most servers: `&`, `<` and `>` must be escaped.
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The id of the last notification, so the next one replaces it instead of stacking.
#[cfg(target_os = "linux")]
static LAST_NOTIFICATION_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(target_os = "linux")]
pub fn show_notification(title: &str, artist: &str, album: &str) {
    // The summary is plain text by the spec; only the body is markup
    let title = title.to_string();
    let artist = escape_markup(artist);
    let album = escape_markup(album);

    std::thread::spawn(move || {
        let body = if !album.is_empty() && album != "Unknown Album" {
            format!("{}\n{}", artist, album)
        } else {
            artist
        };

        // Use a lightweight, synchronous or async one-shot D-Bus connection
        if let Ok(connection) = zbus::blocking::Connection::session() {
            let hints = std::collections::HashMap::<&str, zbus::zvariant::Value>::new();
            let actions: Vec<&str> = Vec::new();
            let id = std::sync::atomic::AtomicU32::load(
                &LAST_NOTIFICATION_ID,
                std::sync::atomic::Ordering::Relaxed,
            );
            let reply = connection.call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "mixed",
                    id,
                    "audio-player",
                    &title,
                    &body,
                    actions,
                    hints,
                    3500i32, // 3.5 seconds
                ),
            );
            if let Some(new_id) = reply.ok().and_then(|m| m.body().deserialize::<u32>().ok()) {
                LAST_NOTIFICATION_ID.store(new_id, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
}

#[cfg(not(target_os = "linux"))]
pub fn show_notification(_title: &str, _artist: &str, _album: &str) {}

#[cfg(test)]
mod tests {
    #[test]
    fn markup_characters_are_escaped() {
        assert_eq!(
            super::escape_markup("AC/DC <live> & more"),
            "AC/DC &lt;live&gt; &amp; more"
        );
    }
}
