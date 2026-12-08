use std::path::{Path, PathBuf};

pub fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', b'f' | b's', ..] => Some("image/avif"),
        _ => None,
    }
}

pub fn cache_file(dir: &Path, server: &str, rom_id: i64, path: &str) -> PathBuf {
    let mut hash = 0xcbf29ce484222325u64;
    for b in server.bytes().chain(std::iter::once(0)).chain(path.bytes()) {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    dir.join(format!("{rom_id}-{hash:016x}.{CACHE_EXT}"))
}

const CACHE_EXT: &str = "img";

pub fn remove_unkeyed_entries(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some((stem, ext)) = name.to_str().and_then(|n| n.rsplit_once('.')) else { continue };
        let unkeyed_ext = ["jpg", "jpeg", "png", "gif", "webp"].contains(&ext);
        let unkeyed_stem = stem.split_once('-').is_some_and(|(id, h)| !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && h.len() == 16 && h.chars().all(|c| c.is_ascii_hexdigit()));
        if unkeyed_ext && unkeyed_stem {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_known_by_its_first_bytes() {
        let cases: [(&[u8], &str); 6] = [
            (b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", "image/png"),
            (b"\xFF\xD8\xFF\xE0\0\x10JFIF", "image/jpeg"),
            (b"GIF87a\x01\0\x01\0", "image/gif"),
            (b"GIF89a\x01\0\x01\0", "image/gif"),
            (b"RIFF\x24\0\0\0WEBPVP8 ", "image/webp"),
            (b"\0\0\0\x20ftypavif\0\0\0\0", "image/avif"),
        ];
        for (bytes, mime) in cases {
            assert_eq!(image_mime(bytes), Some(mime));
        }
        assert_eq!(image_mime(b"\0\0\0\x20ftypavis"), Some("image/avif"));
    }

    #[test]
    fn what_a_server_says_when_it_is_not_giving_an_image_is_not_one() {
        let not_images: [&[u8]; 11] = [
            b"",
            b"\xFF",
            b"<!doctype html><html>RomM</html>",
            b"<html><body>502 Bad Gateway</body></html>",
            b"{\"detail\": \"Not Found\"}",
            b"Not Found",
            b"\x89PNG",                  // cut short
            b"RIFF\x24\0\0\0WAVEfmt ",   // a RIFF file that is not WebP
            b"\0\0\0\x20ftypmp42",       // an MP4
            b"GIF90a",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        ];
        for bytes in not_images {
            assert_eq!(image_mime(bytes), None, "{:?}", String::from_utf8_lossy(bytes));
        }
    }

    #[test]
    fn a_cover_is_kept_per_server_game_and_path() {
        let dir = Path::new("/data/covers");
        let a = cache_file(dir, "http://romm.lan:8080", 12, "/assets/romm/resources/roms/1/12/cover/small.webp?ts=1");
        assert_eq!(a, cache_file(dir, "http://romm.lan:8080", 12, "/assets/romm/resources/roms/1/12/cover/small.webp?ts=1"), "the same cover is found again");
        assert_eq!(a.parent(), Some(dir));
        assert!(a.file_name().unwrap().to_str().unwrap().starts_with("12-") && a.extension().unwrap() == "img", "{a:?}");

        let other_server = cache_file(dir, "https://romm.example.com", 12, "/assets/romm/resources/roms/1/12/cover/small.webp?ts=1");
        let other_game = cache_file(dir, "http://romm.lan:8080", 13, "/assets/romm/resources/roms/1/12/cover/small.webp?ts=1");
        let changed_cover = cache_file(dir, "http://romm.lan:8080", 12, "/assets/romm/resources/roms/1/12/cover/small.webp?ts=2");
        for other in [&other_server, &other_game, &changed_cover] {
            assert_ne!(&a, other);
        }
    }

    #[test]
    fn where_the_server_ends_and_the_path_begins_is_part_of_the_name() {
        let dir = Path::new("/c");
        assert_ne!(cache_file(dir, "http://a", 1, "b/x"), cache_file(dir, "http://ab", 1, "/x"));
        assert_ne!(cache_file(dir, "a", 1, "bc"), cache_file(dir, "ab", 1, "c"));
    }

    #[test]
    fn covers_kept_before_servers_were_part_of_the_name_are_removed_and_nothing_else_is() {
        let t = tempfile::tempdir().unwrap();
        let old = ["12-0123456789abcdef.jpg", "7-fedcba9876543210.webp", "7-fedcba9876543210.png", "7-fedcba9876543210.jpeg", "7-fedcba9876543210.gif"];
        let keep = ["12-0123456789abcdef.img", "notes.txt", "12-short.jpg", "x-0123456789abcdef.jpg", "-0123456789abcdef.jpg", "12-0123456789abcdeg.jpg", "no-extension"];
        for n in old.iter().chain(&keep) {
            std::fs::write(t.path().join(n), b"x").unwrap();
        }
        std::fs::create_dir(t.path().join("12-0123456789abcdef.png.d")).unwrap();

        remove_unkeyed_entries(t.path());

        let mut left: Vec<String> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        let mut want: Vec<String> = keep.iter().map(|s| s.to_string()).chain(["12-0123456789abcdef.png.d".to_string()]).collect();
        want.sort();
        assert_eq!(left, want);
        remove_unkeyed_entries(&t.path().join("not-there")); // no folder is not an error
    }
}
