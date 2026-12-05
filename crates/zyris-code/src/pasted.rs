//! Pictures put into a draft (user decision, 2026-12-05): from the clipboard with Ctrl+V, or as an
//! image file's path dropped or pasted into the terminal.
//!
//! **The draft carries a marker, not the bytes.** `[Image #1]` goes in where the cursor was; the
//! picture waits in `State::images` and goes out with the message whose text still holds its
//! marker. Deleting the marker is how a person takes a picture back out.

use std::path::Path;

/// A picture waiting to go out with a message.
#[derive(Clone, PartialEq)]
pub struct Image {
    pub name: String,
    pub media_type: String,
    pub bytes: Vec<u8>,
}

/// Bytes stay out of the trace and the logs.
impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("name", &self.name)
            .field("media_type", &self.media_type)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

impl Image {
    /// Whether it fits one inline datum, the only way the gateway takes bytes.
    pub fn fits(&self) -> bool {
        self.bytes.len() <= zyris::INLINE_BLOB_MAX
    }
}

/// The picture types an agent reads, by file extension.
pub fn media_type_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

/// A pasted text that is nothing but image file paths, one per line, read in. `None` when any line
/// is something else: then it is text, and goes in as typed.
///
/// Terminals hand a dropped file over as its path, some quoted (`'/a b.png'`), some as a
/// `file://` URL.
// shortcut: a percent-encoded `file://` path (spaces as %20) is not decoded; decode it if a
// terminal that sends one is seen.
pub fn files_in(text: &str) -> Option<Vec<Image>> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    lines
        .into_iter()
        .map(|line| {
            let unquoted = line
                .strip_prefix('\'')
                .and_then(|l| l.strip_suffix('\''))
                .or_else(|| line.strip_prefix('"').and_then(|l| l.strip_suffix('"')))
                .unwrap_or(line);
            let path = Path::new(unquoted.strip_prefix("file://").unwrap_or(unquoted));
            let media_type = media_type_of(path)?;
            let bytes = std::fs::read(path).ok()?;
            Some(Image {
                name: path.file_name()?.to_string_lossy().into_owned(),
                media_type: media_type.to_string(),
                bytes,
            })
        })
        .collect()
}

/// The pictures whose markers `text` still holds, as the datums the message carries.
pub fn datums(images: &[(String, Image)], text: &str) -> Vec<zyris::Datum> {
    images
        .iter()
        .filter(|(marker, _)| text.contains(marker.as_str()))
        .map(|(_, image)| zyris::Datum::Image {
            name: image.name.clone(),
            description: None,
            media_type: image.media_type.clone(),
            blob: zyris::Blob::from_bytes(image.bytes.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_image_path_is_read_in_and_anything_else_is_text() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a b.png");
        std::fs::write(&png, b"\x89PNG").unwrap();
        let shown = png.display().to_string();
        for pasted in [shown.clone(), format!("'{shown}'"), format!("file://{shown}\n")] {
            let got = files_in(&pasted).unwrap_or_else(|| panic!("{pasted:?} was not read"));
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].name, "a b.png");
            assert_eq!(got[0].media_type, "image/png");
            assert_eq!(&got[0].bytes[..], b"\x89PNG");
        }
        assert!(files_in("hello").is_none());
        assert!(files_in(&format!("{shown}\nand some words")).is_none(), "mixed is text");
        assert!(files_in("/nowhere/x.png").is_none(), "a path to nothing is text");
        let txt = dir.path().join("notes.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(files_in(&txt.display().to_string()).is_none(), "not a picture");
    }

    #[test]
    fn only_the_pictures_still_marked_go_out() {
        let image = |name: &str| Image {
            name: name.into(),
            media_type: "image/png".into(),
            bytes: b"x".to_vec(),
        };
        let images =
            vec![("[Image #1]".to_string(), image("a.png")), ("[Image #2]".into(), image("b.png"))];
        let sent = datums(&images, "look at [Image #2]");
        assert_eq!(sent.len(), 1);
        assert!(matches!(&sent[0], zyris::Datum::Image { name, .. } if name == "b.png"));
    }
}
