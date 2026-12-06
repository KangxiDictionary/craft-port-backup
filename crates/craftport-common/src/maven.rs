// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::cmp::Ordering;

/// Identify the weights of special identifiers officially defined by Maven
fn qualifier_rank(s: &str) -> Option<i32> {
    match s.to_ascii_lowercase().as_str() {
        "alpha" | "a" => Some(-5),
        "beta" | "b" => Some(-4),
        "milestone" | "m" => Some(-3),
        "rc" | "cr" | "pre" => Some(-2),
        "snapshot" => Some(-1),
        "" | "final" | "ga" | "release" => Some(0),
        "sp" => Some(1),     // Service Pack is greater than the official version
        "mojang" => Some(2), // Mojang's fix packs have the highest priority
        _ => None,
    }
}

/// Compare version snippets
fn compare_token(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Greater,
        (Err(_), Ok(_)) => Ordering::Less,
        (Err(_), Err(_)) => match (qualifier_rank(a), qualifier_rank(b)) {
            (Some(ra), Some(rb)) => ra.cmp(&rb),
            _ => a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()),
        },
    }
}

/// Maven version comparison; returns None if it is not a standard Maven version
pub fn compare_maven_rules(candidate: &str, current: &str) -> Option<Ordering> {
    let mut ia = candidate.split(['.', '-', '+', '_']);
    let mut ib = current.split(['.', '-', '+', '_']);

    loop {
        match (ia.next(), ib.next()) {
            (Some(pa), Some(pb)) => {
                let cmp = compare_token(pa, pb);
                if cmp != Ordering::Equal {
                    return Some(cmp);
                }
            }
            (Some(pa), None) => {
                if let Some(rank) = qualifier_rank(pa) {
                    return Some(if rank > 0 {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    });
                }
                if pa.parse::<u64>().is_ok() {
                    return Some(Ordering::Greater);
                }
                return None; // Unable to determine
            }
            (None, Some(pb)) => {
                if let Some(rank) = qualifier_rank(pb) {
                    return Some(if rank < 0 {
                        Ordering::Greater
                    } else {
                        Ordering::Less
                    });
                }
                if pb.parse::<u64>().is_ok() {
                    return Some(Ordering::Less);
                }
                return None;
            }
            (None, None) => return Some(Ordering::Equal),
        }
    }
}

/// Convert Maven coordinate `group:artifact:version[:classifier]` into relative jar path.
pub fn coordinate_to_path(coordinate: &str) -> Option<String> {
    MavenCoordinate::parse(coordinate).map(|c| c.to_path())
}

/// Parsed Maven coordinate (`group:artifact:version[:classifier][@ext]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MavenCoordinate<'a> {
    pub group: &'a str,
    pub artifact: &'a str,
    pub version: &'a str,
    pub classifier: Option<&'a str>,
    /// File extension without leading dot; defaults to `"jar"`.
    pub extension: &'a str,
}

impl<'a> MavenCoordinate<'a> {
    /// Parse a Maven coordinate string, rejecting empty segments or extra colon-separated fields.
    pub fn parse(input: &'a str) -> Option<Self> {
        let (name, extension) = match input.split_once('@') {
            Some((p, ext)) if !ext.is_empty() => (p, ext),
            Some(_) => return None,
            None => (input, "jar"),
        };

        let mut parts = name.split(':');
        let group = parts.next().filter(|s| !s.is_empty())?;
        let artifact = parts.next().filter(|s| !s.is_empty())?;
        let version = parts.next().filter(|s| !s.is_empty())?;
        let classifier = match parts.next() {
            Some("") => return None,
            other => other,
        };
        if parts.next().is_some() {
            return None;
        }

        Some(Self {
            group,
            artifact,
            version,
            classifier,
            extension,
        })
    }

    /// Return `group:artifact` (without version or classifier).
    pub fn group_artifact(&self) -> String {
        format!("{}:{}", self.group, self.artifact)
    }

    /// Return `group:artifact:version` (without classifier or extension).
    pub fn base_coord(&self) -> String {
        format!("{}:{}:{}", self.group, self.artifact, self.version)
    }

    /// Convert this coordinate into its relative Maven repository path.
    pub fn to_path(&self) -> String {
        let group_path = self.group.replace('.', "/");
        let file_name = match self.classifier {
            Some(classifier) => format!(
                "{}-{}-{}.{}",
                self.artifact, self.version, classifier, self.extension
            ),
            None => format!("{}-{}.{}", self.artifact, self.version, self.extension),
        };
        format!(
            "{group_path}/{}/{}/{file_name}",
            self.artifact, self.version
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compare_maven_rules_service_pack() {
        assert_eq!(
            compare_maven_rules("1.0-sp", "1.0"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("1.0.1", "1.0-sp"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare_maven_rules("1.0", "1.0-sp"), Some(Ordering::Less));
    }

    #[test]
    fn test_compare_maven_rules_mojang_qualifier() {
        assert_eq!(
            compare_maven_rules("3.3.3-mojang-2.15.0", "3.3.3"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("3.3.3", "3.3.3-mojang-2.15.0"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_maven_rules("3.3.3-mojang-2.15.0", "3.3.3-sp"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("3.3.3-mojang-2.15.0", "3.3.3-mojang-2.14.2"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("3.3.4", "3.3.3-mojang-2.15.0"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("3.3.3-MOJANG-2.15.0", "3.3.3"),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn test_compare_maven_rules_prereleases() {
        assert_eq!(
            compare_maven_rules("1.0", "1.0-alpha"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("1.0-beta", "1.0-alpha"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("1.0-rc", "1.0-beta"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("1.0", "1.0-snapshot"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("1.0-snapshot", "1.0-rc"),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn test_compare_maven_rules_numeric_segments() {
        assert_eq!(
            compare_maven_rules("0.16.10", "0.16.9"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("14.23.5.2860", "14.23.5.2859"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("21.1.77", "20.4.80"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_maven_rules("1.21.1", "1.21"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare_maven_rules("1.21", "1.21"), Some(Ordering::Equal));
    }

    #[test]
    fn test_maven_artifact_path() {
        assert_eq!(
            coordinate_to_path("com.mojang:authlib:1.5.25"),
            Some("com/mojang/authlib/1.5.25/authlib-1.5.25.jar".to_string())
        );

        assert_eq!(
            coordinate_to_path("org.lwjgl:lwjgl:3.3.3:natives-linux"),
            Some("org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar".to_string())
        );

        assert_eq!(
            coordinate_to_path("de.oceanlabs.mcp:mcp_config:1.20.1@zip"),
            Some("de/oceanlabs/mcp/mcp_config/1.20.1/mcp_config-1.20.1.zip".to_string())
        );

        assert_eq!(
            coordinate_to_path("de.oceanlabs.mcp:mcp_config:1.20.1:mappings@txt"),
            Some("de/oceanlabs/mcp/mcp_config/1.20.1/mcp_config-1.20.1-mappings.txt".to_string())
        );

        assert_eq!(coordinate_to_path("invalid-name"), None);
    }

    #[test]
    fn test_maven_coordinate_parse_valid() {
        let basic = MavenCoordinate::parse("com.mojang:authlib:1.5.25").expect("valid basic coord");
        assert_eq!(basic.group, "com.mojang");
        assert_eq!(basic.artifact, "authlib");
        assert_eq!(basic.version, "1.5.25");
        assert_eq!(basic.classifier, None);
        assert_eq!(basic.extension, "jar");
        assert_eq!(basic.group_artifact(), "com.mojang:authlib");
        assert_eq!(basic.base_coord(), "com.mojang:authlib:1.5.25");
        assert_eq!(
            basic.to_path(),
            "com/mojang/authlib/1.5.25/authlib-1.5.25.jar"
        );

        let with_cls_ext =
            MavenCoordinate::parse("de.oceanlabs.mcp:mcp_config:1.20.1:mappings@txt")
                .expect("valid coord with classifier and extension");
        assert_eq!(with_cls_ext.group, "de.oceanlabs.mcp");
        assert_eq!(with_cls_ext.artifact, "mcp_config");
        assert_eq!(with_cls_ext.version, "1.20.1");
        assert_eq!(with_cls_ext.classifier, Some("mappings"));
        assert_eq!(with_cls_ext.extension, "txt");
        assert_eq!(with_cls_ext.group_artifact(), "de.oceanlabs.mcp:mcp_config");
        assert_eq!(
            with_cls_ext.base_coord(),
            "de.oceanlabs.mcp:mcp_config:1.20.1"
        );
        assert_eq!(
            with_cls_ext.to_path(),
            "de/oceanlabs/mcp/mcp_config/1.20.1/mcp_config-1.20.1-mappings.txt"
        );
    }

    #[test]
    fn test_maven_coordinate_parse_invalid() {
        for invalid in [
            "",
            "group",
            "group:artifact",
            ":artifact:1.0",
            "group::1.0",
            "group:artifact:",
            "group:artifact:1.0:",
            "group:artifact:1.0:cls:extra",
            "group:artifact:1.0@",
            "group:artifact:1.0:cls@",
        ] {
            assert_eq!(
                MavenCoordinate::parse(invalid),
                None,
                "expected None for '{invalid}'"
            );
        }
    }
}
