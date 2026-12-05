// SPDX-FileCopyrightText: 2026 The Adwaita Craft Launcher Authors
// SPDX-License-Identifier: GPL-3.0-or-later

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LwjglMajor {
    V2,
    V3,
}

/// Detect LWJGL major generation from a single Maven coordinate.
pub fn lwjgl_major_from_coord(coord: &str) -> Option<LwjglMajor> {
    let coord = coord.split_once('@').map_or(coord, |(p, _)| p);
    let mut parts = coord.split(':');
    let (group, artifact) = (parts.next()?, parts.next()?);

    if artifact != "lwjgl" {
        return None;
    }

    match group {
        "org.lwjgl.lwjgl" => Some(LwjglMajor::V2),
        "org.lwjgl" => Some(LwjglMajor::V3),
        _ => None,
    }
}

/// Detect the highest LWJGL major generation from any iterator of Maven coordinates.
pub fn detect_lwjgl_major<I, S>(coords: I) -> Option<LwjglMajor>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    coords
        .into_iter()
        .filter_map(|c| lwjgl_major_from_coord(c.as_ref()))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lwjgl_major_from_coord() {
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"),
            Some(LwjglMajor::V2)
        );
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl.lwjgl:lwjgl:2.9.4:natives-linux@jar"),
            Some(LwjglMajor::V2)
        );
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl:lwjgl:3.3.3"),
            Some(LwjglMajor::V3)
        );
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl:lwjgl:3.3.3:natives-linux"),
            Some(LwjglMajor::V3)
        );
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl:lwjgl:3.3.3@jar"),
            Some(LwjglMajor::V3)
        );

        // Non-core LWJGL artifacts and unrelated coordinates should return None.
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl:lwjgl-jemalloc:3.3.3"),
            None
        );
        assert_eq!(lwjgl_major_from_coord("org.lwjgl:lwjgl-glfw:3.3.3"), None);
        assert_eq!(
            lwjgl_major_from_coord("org.lwjgl.lwjgl:lwjgl_util:2.9.4-nightly-20150209"),
            None
        );
        assert_eq!(lwjgl_major_from_coord("com.mojang:lwjgl:1.0.0"), None);
        assert_eq!(lwjgl_major_from_coord("com.mojang:authlib:6.0.55"), None);
        assert_eq!(lwjgl_major_from_coord("invalid-coord"), None);
        assert_eq!(lwjgl_major_from_coord(""), None);
    }

    #[test]
    fn test_detect_lwjgl_major() {
        assert!(LwjglMajor::V2 < LwjglMajor::V3);

        let empty: [&str; 0] = [];
        assert_eq!(detect_lwjgl_major(empty), None);

        assert_eq!(
            detect_lwjgl_major([
                "com.mojang:authlib:6.0.55",
                "org.lwjgl:lwjgl-jemalloc:3.3.3",
                "org.lwjgl:lwjgl-glfw:3.3.3",
            ]),
            None
        );

        assert_eq!(
            detect_lwjgl_major([
                "com.mojang:authlib:1.5.25",
                "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209",
                "org.lwjgl.lwjgl:lwjgl_util:2.9.4-nightly-20150209",
            ]),
            Some(LwjglMajor::V2)
        );

        assert_eq!(
            detect_lwjgl_major([
                "com.mojang:authlib:6.0.55",
                "org.lwjgl:lwjgl:3.3.3",
                "org.lwjgl:lwjgl-jemalloc:3.3.3",
            ]),
            Some(LwjglMajor::V3)
        );

        // When both V2 and V3 are present, the highest major generation (V3) wins regardless of order.
        assert_eq!(
            detect_lwjgl_major([
                "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209",
                "org.lwjgl:lwjgl:3.3.3",
            ]),
            Some(LwjglMajor::V3)
        );
        assert_eq!(
            detect_lwjgl_major([
                "org.lwjgl:lwjgl:3.3.3",
                "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209",
            ]),
            Some(LwjglMajor::V3)
        );
    }
}
