// SPDX-FileCopyrightText: 2026 The Craft Port Authors
// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::{BTreeMap, HashSet},
    env,
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use craftport_common::{arch::Arch, platform::Libc};
use craftport_minecraft::VersionMetadata;
use tracing::{debug, info, warn};

const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
const ELFCLASS32: u8 = 1;
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_DYN: u16 = 3;
const EM_386: u16 = 3;
const EM_ARM: u16 = 40;
const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;

const GCOMPAT_CANDIDATES: &[&str] = &["libgcompat.so.0", "libgcompat.so"];

/// Directly inspect the 20-byte ELF header to determine if it is compatible.
fn is_compatible_elf_so(path: &Path, arch: Option<Arch>, is_64bit: bool) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };

    let mut header = [0u8; 20];
    if file.read_exact(&mut header).is_err() {
        return false;
    }

    // First 4-byte magic number \x7fELF
    if header[0..4] != ELF_MAGIC {
        return false;
    }

    // Byte 5 (EI_CLASS): 0x02 = 64-bit, 0x01 = 32-bit
    let expected_class = if is_64bit { ELFCLASS64 } else { ELFCLASS32 };
    if header[4] != expected_class {
        return false;
    }

    // Byte 6 (EI_DATA): x86_64 & aarch64 = little-endian (0x01)
    if header[5] != ELFDATA2LSB {
        return false;
    }

    // Must be a shared object (ET_DYN) and match the target architecture
    let e_type = u16::from_le_bytes([header[16], header[17]]);
    if e_type != ET_DYN {
        return false;
    }

    let e_machine = u16::from_le_bytes([header[18], header[19]]);
    match (arch, is_64bit) {
        (Some(Arch::X64), true) => e_machine == EM_X86_64,
        (Some(Arch::X64), false) => e_machine == EM_386,
        (Some(Arch::Aarch64), true) => e_machine == EM_AARCH64,
        (Some(Arch::Aarch64), false) => e_machine == EM_ARM,

        (None, _) => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NativeLibKind {
    Glfw,
    OpenAl,
    FreeType,
    Sdl3,
    // Do not replace jemalloc; musl should use the system allocator directly, as the distro-compiled jemalloc is incompatible with LWJGL.
}

impl NativeLibKind {
    pub const ALL: &[Self] = &[Self::Glfw, Self::OpenAl, Self::FreeType, Self::Sdl3];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Glfw => "GLFW",
            Self::OpenAl => "OpenAL",
            Self::FreeType => "FreeType",
            Self::Sdl3 => "SDL3",
        }
    }

    pub const fn jvm_property(self) -> &'static str {
        match self {
            Self::Glfw => "org.lwjgl.glfw.libname",
            Self::OpenAl => "org.lwjgl.openal.libname",
            Self::FreeType => "org.lwjgl.freetype.libname",
            Self::Sdl3 => "org.lwjgl.sdl.libname",
        }
    }

    pub const fn candidates(self) -> &'static [&'static str] {
        match self {
            Self::Glfw => &["libglfw.so.3", "libglfw.so"],
            Self::OpenAl => &["libopenal.so.1", "libopenal.so"],
            Self::FreeType => &["libfreetype.so.6", "libfreetype.so"],
            Self::Sdl3 => &["libSDL3.so.0", "libSDL3.so"],
        }
    }
    pub const fn maven_prefix(self) -> &'static str {
        match self {
            Self::Glfw => "org.lwjgl:lwjgl-glfw:",
            Self::OpenAl => "org.lwjgl:lwjgl-openal:",
            Self::FreeType => "org.lwjgl:lwjgl-freetype:",
            Self::Sdl3 => "org.lwjgl:lwjgl-sdl:",
        }
    }
}

/// Maintain the list manually, bypass the dynamic linker, and steer clear of dlopen (unlike PrismLauncher ;)
pub fn build_search_dirs(
    ld_library_path: Option<&OsStr>,
    arch: Option<Arch>,
    is_64bit: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |path: PathBuf| {
        if !path.as_os_str().is_empty() && seen.insert(path.clone()) {
            dirs.push(path);
        }
    };

    // LD_LIBRARY_PATH (compatible with user-defined, NixOS, container, and other environments)
    if let Some(raw) = ld_library_path {
        for path in env::split_paths(raw) {
            push_unique(path);
        }
    }

    // multiarch (Debian / Ubuntu)
    // Prevent glibc pollution under musl
    if !Libc::current().is_musl() {
        let multiarch_dirs: &[&str] = match (arch, is_64bit) {
            (Some(Arch::X64), true) => &["/usr/lib/x86_64-linux-gnu", "/lib/x86_64-linux-gnu"],
            (Some(Arch::X64), false) => &["/usr/lib/i386-linux-gnu", "/lib/i386-linux-gnu"],
            (Some(Arch::Aarch64), true) => {
                &["/usr/lib/aarch64-linux-gnu", "/lib/aarch64-linux-gnu"]
            }
            (Some(Arch::Aarch64), false) => {
                &["/usr/lib/arm-linux-gnueabihf", "/lib/arm-linux-gnueabihf"]
            }
            (None, _) => &[],
        };

        for dir in multiarch_dirs {
            push_unique(PathBuf::from(dir));
        }
    }

    // Fedora / openSUSE / Arch / Alpine / Void / Gentoo etc.
    let standard_dirs: &[&str] = if is_64bit {
        &[
            "/usr/lib64",
            "/lib64",
            "/usr/lib",
            "/lib",
            "/usr/local/lib64",
            "/usr/local/lib",
        ]
    } else {
        &[
            "/usr/lib32",
            "/lib32",
            "/usr/lib",
            "/lib",
            "/usr/local/lib32",
            "/usr/local/lib",
        ]
    };

    for dir in standard_dirs {
        push_unique(PathBuf::from(dir));
    }

    dirs
}

pub fn library_search_dirs(is_64bit: bool) -> Vec<PathBuf> {
    build_search_dirs(
        std::env::var_os("LD_LIBRARY_PATH").as_deref(),
        Arch::current(),
        is_64bit,
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemNativeLibs {
    libs: BTreeMap<NativeLibKind, PathBuf>,
}

fn find_candidates_in_dirs(
    candidates: &[&str],
    dirs: &[PathBuf],
    arch: Option<Arch>,
    is_64bit: bool,
) -> Option<PathBuf> {
    dirs.iter()
        .flat_map(|dir| candidates.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file() && is_compatible_elf_so(path, arch, is_64bit))
}

fn find_in_dirs(
    kind: NativeLibKind,
    dirs: &[PathBuf],
    arch: Option<Arch>,
    is_64bit: bool,
) -> Option<PathBuf> {
    find_candidates_in_dirs(kind.candidates(), dirs, arch, is_64bit)
}

impl SystemNativeLibs {
    pub fn detect_in_dirs(dirs: &[PathBuf], arch: Option<Arch>, is_64bit: bool) -> Self {
        let mut libs = BTreeMap::new();

        for lib in NativeLibKind::ALL {
            if let Some(path) = find_in_dirs(*lib, dirs, arch, is_64bit) {
                info!(
                    "Detected system {} library at {}",
                    lib.name(),
                    path.display()
                );
                libs.insert(*lib, path);
            } else {
                if Libc::current().is_musl() {
                    warn!("System {} library not found", lib.name());
                } else {
                    debug!(
                        "System {} library not found; falling back to bundled library",
                        lib.name()
                    );
                }
            }
        }

        Self { libs }
    }

    pub fn detect(is_64bit: bool) -> Self {
        let dirs = library_search_dirs(is_64bit);

        Self::detect_in_dirs(&dirs, Arch::current(), is_64bit)
    }

    pub fn detect_gcompat_in_dirs(
        dirs: &[PathBuf],
        arch: Option<Arch>,
        is_64bit: bool,
    ) -> Option<PathBuf> {
        let found = find_candidates_in_dirs(GCOMPAT_CANDIDATES, dirs, arch, is_64bit);

        match &found {
            Some(path) => info!("Detected system gcompat library at {}", path.display()),
            None => warn!("System gcompat library not found"),
        }

        found
    }

    pub fn detect_gcompat(is_64bit: bool) -> Option<PathBuf> {
        let dirs = library_search_dirs(is_64bit);
        Self::detect_gcompat_in_dirs(&dirs, Arch::current(), is_64bit)
    }

    pub fn get(&self, kind: NativeLibKind) -> Option<&PathBuf> {
        self.libs.get(&kind)
    }

    /// Apply JVM arguments, override LWJGL 3 native libraries, and skip already overridden arguments.
    pub fn apply_jvm_args(
        &self,
        metadata: &VersionMetadata,
        jvm_args: &mut Vec<String>,
    ) -> Vec<NativeLibKind> {
        let mut applied = Vec::new();
        let active_libs = metadata.active_libraries();

        for (&kind, path) in &self.libs {
            if !active_libs
                .iter()
                .any(|lib| lib.name.starts_with(kind.maven_prefix()))
            {
                continue;
            }

            let prefix = format!("-D{}=", kind.jvm_property());

            if jvm_args.iter().any(|arg| arg.starts_with(&prefix)) {
                debug!(
                    "Skipping system {} override because '{}' is already set",
                    kind.name(),
                    kind.jvm_property()
                );
                continue;
            }

            jvm_args.push(format!("{prefix}{}", path.display()));
            applied.push(kind);
        }
        applied
    }

    /// Replace legacy LWJGL 2 libraries with system libraries (applies to older versions only).
    pub fn apply_lwjgl2_overrides(&self, natives_dir: &Path, is_64bit: bool) {
        // Legacy versions always include liblwjgl64.so
        if !natives_dir.join("liblwjgl64.so").exists() {
            return;
        }

        let Some(system_openal) = self.get(NativeLibKind::OpenAl) else {
            return;
        };

        let target_name = if is_64bit {
            "libopenal64.so"
        } else {
            "libopenal.so"
        };

        let target = natives_dir.join(target_name);

        // Not extracted (e.g. modern LWJGL 3 on 64-bit), nothing to replace.
        if fs::symlink_metadata(&target).is_err() {
            return;
        }

        // Avoid deleting the original library if creating the symlink fails
        let tmp_link = natives_dir.join(format!(".{target_name}.tmp"));
        let _ = fs::remove_file(&tmp_link);

        if let Err(err) = std::os::unix::fs::symlink(system_openal, &tmp_link) {
            warn!(
                "Failed to create temporary symlink for '{}': {err}",
                target.display()
            );
            return;
        }

        if let Err(err) = fs::rename(&tmp_link, &target) {
            let _ = fs::remove_file(&tmp_link);
            warn!(
                "Failed to replace '{}' with system OpenAL '{}': {err}",
                target.display(),
                system_openal.display()
            );
            return;
        }

        info!(
            "Replaced '{}' with system OpenAL at {}",
            target.display(),
            system_openal.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use craftport_common::fs::TempDirGuard;
    use craftport_minecraft::{
        AssetIndexInfo, DownloadFile, Library, OsRule, Rule, RuleAction, VersionDownloads,
        VersionMetadata, VersionType,
    };

    use super::*;

    fn make_elf_header(class: u8, data: u8, e_type: u16, e_machine: u16) -> [u8; 20] {
        let mut header = [0u8; 20];
        header[0..4].copy_from_slice(&ELF_MAGIC);
        header[4] = class;
        header[5] = data;
        header[16..18].copy_from_slice(&e_type.to_le_bytes());
        header[18..20].copy_from_slice(&e_machine.to_le_bytes());
        header
    }

    fn write_bytes(path: &Path, bytes: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("failed to create parent directory");
        }
        fs::write(path, bytes).expect("failed to write test file");
    }

    fn mock_library(name: &str, rules: Option<Vec<Rule>>) -> Library {
        Library {
            name: name.to_string(),
            downloads: None,
            url: None,
            sha1: None,
            size: None,
            natives: None,
            rules,
            extract: None,
        }
    }

    fn mock_metadata(libraries: Vec<Library>) -> VersionMetadata {
        VersionMetadata {
            id: "1.21.4".to_string(),
            version_type: VersionType::Release,
            main_class: "net.minecraft.client.main.Main".to_string(),
            minecraft_arguments: None,
            arguments: None,
            assets: Some("19".to_string()),
            asset_index: AssetIndexInfo {
                id: "19".to_string(),
                sha1: "abc123".to_string(),
                size: 100,
                total_size: 200,
                url: "https://example.com/assets.json".to_string(),
            },
            downloads: VersionDownloads {
                client: DownloadFile {
                    sha1: "def456".to_string(),
                    size: 1000,
                    url: "https://example.com/client.jar".to_string(),
                },
                server: None,
            },
            java_version: None,
            libraries,
        }
    }

    #[test]
    fn test_native_lib_kind_metadata() {
        assert_eq!(
            NativeLibKind::ALL,
            &[
                NativeLibKind::Glfw,
                NativeLibKind::OpenAl,
                NativeLibKind::FreeType,
                NativeLibKind::Sdl3,
            ]
        );

        assert_eq!(NativeLibKind::Glfw.name(), "GLFW");
        assert_eq!(NativeLibKind::Glfw.jvm_property(), "org.lwjgl.glfw.libname");
        assert_eq!(
            NativeLibKind::Glfw.candidates(),
            &["libglfw.so.3", "libglfw.so"]
        );
        assert_eq!(NativeLibKind::Glfw.maven_prefix(), "org.lwjgl:lwjgl-glfw:");

        assert_eq!(NativeLibKind::OpenAl.name(), "OpenAL");
        assert_eq!(
            NativeLibKind::OpenAl.jvm_property(),
            "org.lwjgl.openal.libname"
        );
        assert_eq!(
            NativeLibKind::OpenAl.candidates(),
            &["libopenal.so.1", "libopenal.so"]
        );
        assert_eq!(
            NativeLibKind::OpenAl.maven_prefix(),
            "org.lwjgl:lwjgl-openal:"
        );

        assert_eq!(NativeLibKind::FreeType.name(), "FreeType");
        assert_eq!(
            NativeLibKind::FreeType.jvm_property(),
            "org.lwjgl.freetype.libname"
        );
        assert_eq!(
            NativeLibKind::FreeType.candidates(),
            &["libfreetype.so.6", "libfreetype.so"]
        );
        assert_eq!(
            NativeLibKind::FreeType.maven_prefix(),
            "org.lwjgl:lwjgl-freetype:"
        );

        assert_eq!(NativeLibKind::Sdl3.name(), "SDL3");
        assert_eq!(NativeLibKind::Sdl3.jvm_property(), "org.lwjgl.sdl.libname");
        assert_eq!(
            NativeLibKind::Sdl3.candidates(),
            &["libSDL3.so.0", "libSDL3.so"]
        );
        assert_eq!(NativeLibKind::Sdl3.maven_prefix(), "org.lwjgl:lwjgl-sdl:");
    }

    #[test]
    fn test_is_compatible_elf_so() {
        let temp = TempDirGuard::create_in_temp("native-libs-elf").expect("create temp dir");

        let x86_64 = temp.path().join("x86_64.so");
        let i386 = temp.path().join("i386.so");
        let aarch64 = temp.path().join("aarch64.so");
        let arm = temp.path().join("arm.so");

        write_bytes(
            &x86_64,
            &make_elf_header(ELFCLASS64, ELFDATA2LSB, ET_DYN, EM_X86_64),
        );
        write_bytes(
            &i386,
            &make_elf_header(ELFCLASS32, ELFDATA2LSB, ET_DYN, EM_386),
        );
        write_bytes(
            &aarch64,
            &make_elf_header(ELFCLASS64, ELFDATA2LSB, ET_DYN, EM_AARCH64),
        );
        write_bytes(
            &arm,
            &make_elf_header(ELFCLASS32, ELFDATA2LSB, ET_DYN, EM_ARM),
        );

        // Matching architecture and bitness succeed
        assert!(is_compatible_elf_so(&x86_64, Some(Arch::X64), true));
        assert!(is_compatible_elf_so(&i386, Some(Arch::X64), false));
        assert!(is_compatible_elf_so(&aarch64, Some(Arch::Aarch64), true));
        assert!(is_compatible_elf_so(&arm, Some(Arch::Aarch64), false));

        // Cross-architecture, bitness mismatch, and unknown arch fail
        assert!(!is_compatible_elf_so(&x86_64, Some(Arch::X64), false));
        assert!(!is_compatible_elf_so(&x86_64, Some(Arch::Aarch64), true));
        assert!(!is_compatible_elf_so(&x86_64, None, true));
        assert!(!is_compatible_elf_so(&i386, Some(Arch::X64), true));
        assert!(!is_compatible_elf_so(&aarch64, Some(Arch::X64), true));
        assert!(!is_compatible_elf_so(&arm, Some(Arch::Aarch64), true));

        // Bad magic, big-endian, non-ET_DYN, truncated, and missing files fail
        let bad_magic = temp.path().join("bad_magic.so");
        write_bytes(&bad_magic, b"NOT_AN_ELF_BINARY_00");
        assert!(!is_compatible_elf_so(&bad_magic, Some(Arch::X64), true));

        let big_endian = temp.path().join("big_endian.so");
        write_bytes(
            &big_endian,
            &make_elf_header(ELFCLASS64, 2, ET_DYN, EM_X86_64),
        );
        assert!(!is_compatible_elf_so(&big_endian, Some(Arch::X64), true));

        let executable = temp.path().join("et_exec.so");
        write_bytes(
            &executable,
            &make_elf_header(ELFCLASS64, ELFDATA2LSB, 2, EM_X86_64),
        );
        assert!(!is_compatible_elf_so(&executable, Some(Arch::X64), true));

        let truncated = temp.path().join("truncated.so");
        write_bytes(&truncated, b"\x7fELF\x02\x01");
        assert!(!is_compatible_elf_so(&truncated, Some(Arch::X64), true));

        let missing = temp.path().join("does_not_exist.so");
        assert!(!is_compatible_elf_so(&missing, Some(Arch::X64), true));

        // Symlink to valid ELF succeeds; broken symlink fails
        let valid_link = temp.path().join("link_x86_64.so");
        std::os::unix::fs::symlink(&x86_64, &valid_link).expect("create valid symlink");
        assert!(is_compatible_elf_so(&valid_link, Some(Arch::X64), true));

        let broken_link = temp.path().join("broken_link.so");
        std::os::unix::fs::symlink(temp.path().join("gone.so"), &broken_link)
            .expect("create broken symlink");
        assert!(!is_compatible_elf_so(&broken_link, Some(Arch::X64), true));
    }

    #[test]
    fn test_build_search_dirs() {
        let is_musl = Libc::current().is_musl();

        let ld_path = OsString::from("/custom/first::/usr/lib64:/custom/first:/custom/second");
        let dirs = build_search_dirs(Some(ld_path.as_os_str()), Some(Arch::X64), true);

        let mut expected_x64 = vec![
            PathBuf::from("/custom/first"),
            PathBuf::from("/usr/lib64"),
            PathBuf::from("/custom/second"),
        ];
        if !is_musl {
            expected_x64.extend([
                PathBuf::from("/usr/lib/x86_64-linux-gnu"),
                PathBuf::from("/lib/x86_64-linux-gnu"),
            ]);
        }
        expected_x64.extend([
            PathBuf::from("/lib64"),
            PathBuf::from("/usr/lib"),
            PathBuf::from("/lib"),
            PathBuf::from("/usr/local/lib64"),
            PathBuf::from("/usr/local/lib"),
        ]);
        assert_eq!(dirs, expected_x64);

        let dirs_x86_32 = build_search_dirs(None, Some(Arch::X64), false);
        let mut expected_x86_32 = Vec::new();
        if !is_musl {
            expected_x86_32.extend([
                PathBuf::from("/usr/lib/i386-linux-gnu"),
                PathBuf::from("/lib/i386-linux-gnu"),
            ]);
        }
        expected_x86_32.extend([
            PathBuf::from("/usr/lib32"),
            PathBuf::from("/lib32"),
            PathBuf::from("/usr/lib"),
            PathBuf::from("/lib"),
            PathBuf::from("/usr/local/lib32"),
            PathBuf::from("/usr/local/lib"),
        ]);
        assert_eq!(dirs_x86_32, expected_x86_32);

        let dirs_arm64 = build_search_dirs(None, Some(Arch::Aarch64), true);
        if is_musl {
            assert!(!dirs_arm64.contains(&PathBuf::from("/usr/lib/aarch64-linux-gnu")));
            assert!(!dirs_arm64.contains(&PathBuf::from("/lib/aarch64-linux-gnu")));
        } else {
            assert_eq!(
                &dirs_arm64[..2],
                &[
                    PathBuf::from("/usr/lib/aarch64-linux-gnu"),
                    PathBuf::from("/lib/aarch64-linux-gnu"),
                ]
            );
        }

        let dirs_arm32 = build_search_dirs(None, Some(Arch::Aarch64), false);
        if is_musl {
            assert!(!dirs_arm32.contains(&PathBuf::from("/usr/lib/arm-linux-gnueabihf")));
            assert!(!dirs_arm32.contains(&PathBuf::from("/lib/arm-linux-gnueabihf")));
        } else {
            assert_eq!(
                &dirs_arm32[..2],
                &[
                    PathBuf::from("/usr/lib/arm-linux-gnueabihf"),
                    PathBuf::from("/lib/arm-linux-gnueabihf"),
                ]
            );
        }

        let dirs_unknown = build_search_dirs(None, None, true);
        assert_eq!(
            dirs_unknown,
            vec![
                PathBuf::from("/usr/lib64"),
                PathBuf::from("/lib64"),
                PathBuf::from("/usr/lib"),
                PathBuf::from("/lib"),
                PathBuf::from("/usr/local/lib64"),
                PathBuf::from("/usr/local/lib"),
            ]
        );
    }

    #[test]
    fn test_detect_in_dirs_priority_and_filtering() {
        let temp = TempDirGuard::create_in_temp("native-libs-detect").expect("create temp dir");
        let dir1 = temp.path().join("dir1");
        let dir2 = temp.path().join("dir2");
        fs::create_dir_all(&dir1).expect("create dir1");
        fs::create_dir_all(&dir2).expect("create dir2");

        let x64_elf = make_elf_header(ELFCLASS64, ELFDATA2LSB, ET_DYN, EM_X86_64);
        let i386_elf = make_elf_header(ELFCLASS32, ELFDATA2LSB, ET_DYN, EM_386);
        let aarch64_elf = make_elf_header(ELFCLASS64, ELFDATA2LSB, ET_DYN, EM_AARCH64);

        // GLFW: libglfw.so.3 in dir1 should win over libglfw.so in dir1 and libglfw.so.3 in dir2
        let expected_glfw = dir1.join("libglfw.so.3");
        write_bytes(&expected_glfw, &x64_elf);
        write_bytes(&dir1.join("libglfw.so"), &x64_elf);
        write_bytes(&dir2.join("libglfw.so.3"), &x64_elf);

        // OpenAL: dir1 has incompatible 32-bit ELF and a text linker script; dir2 has valid 64-bit ELF
        write_bytes(&dir1.join("libopenal.so.1"), &i386_elf);
        write_bytes(&dir1.join("libopenal.so"), b"GROUP ( /lib/libopenal.so.1 )");
        let expected_openal = dir2.join("libopenal.so.1");
        write_bytes(&expected_openal, &x64_elf);

        // FreeType: dir1 has a directory named libfreetype.so.6; dir2 has valid libfreetype.so
        fs::create_dir_all(dir1.join("libfreetype.so.6")).expect("create decoy dir");
        let expected_freetype = dir2.join("libfreetype.so");
        write_bytes(&expected_freetype, &x64_elf);

        // SDL3: only aarch64 binary exists, which is incompatible with X64
        write_bytes(&dir1.join("libSDL3.so.0"), &aarch64_elf);

        let detected = SystemNativeLibs::detect_in_dirs(&[dir1, dir2], Some(Arch::X64), true);

        assert_eq!(detected.get(NativeLibKind::Glfw), Some(&expected_glfw));
        assert_eq!(detected.get(NativeLibKind::OpenAl), Some(&expected_openal));
        assert_eq!(
            detected.get(NativeLibKind::FreeType),
            Some(&expected_freetype)
        );
        assert_eq!(detected.get(NativeLibKind::Sdl3), None);
    }

    #[test]
    fn test_apply_jvm_args_active_filtering_and_existing_override() {
        let libs = SystemNativeLibs {
            libs: BTreeMap::from([
                (NativeLibKind::Glfw, PathBuf::from("/sys/libglfw.so.3")),
                (NativeLibKind::OpenAl, PathBuf::from("/sys/libopenal.so.1")),
                (
                    NativeLibKind::FreeType,
                    PathBuf::from("/sys/libfreetype.so.6"),
                ),
                (NativeLibKind::Sdl3, PathBuf::from("/sys/libSDL3.so.0")),
            ]),
        };

        // FreeType is restricted to Windows so it is excluded from active_libraries() on Linux.
        let windows_only = Some(vec![Rule {
            action: RuleAction::Allow,
            os: Some(OsRule {
                name: Some("windows".to_string()),
                arch: None,
            }),
            features: None,
        }]);

        let metadata = mock_metadata(vec![
            mock_library("org.lwjgl:lwjgl-glfw:3.3.3", None),
            mock_library("org.lwjgl:lwjgl-openal:3.3.3", None),
            mock_library("org.lwjgl:lwjgl-freetype:3.3.3", windows_only),
            mock_library("org.lwjgl:lwjgl-sdl:3.4.0", None),
        ]);

        // GLFW is already overridden by the user and must be skipped.
        let mut jvm_args = vec![
            "-Xmx2G".to_string(),
            "-Dorg.lwjgl.glfw.libname=/custom/libglfw.so".to_string(),
        ];

        let applied = libs.apply_jvm_args(&metadata, &mut jvm_args);

        assert_eq!(applied, vec![NativeLibKind::OpenAl, NativeLibKind::Sdl3]);
        assert_eq!(
            jvm_args,
            vec![
                "-Xmx2G".to_string(),
                "-Dorg.lwjgl.glfw.libname=/custom/libglfw.so".to_string(),
                "-Dorg.lwjgl.openal.libname=/sys/libopenal.so.1".to_string(),
                "-Dorg.lwjgl.sdl.libname=/sys/libSDL3.so.0".to_string(),
            ]
        );
    }

    #[test]
    fn test_apply_lwjgl2_overrides() {
        let temp = TempDirGuard::create_in_temp("native-libs-lwjgl2").expect("create temp dir");
        let sys_openal_64 = temp.path().join("sys/libopenal64.so.1");
        let sys_openal_32 = temp.path().join("sys/libopenal32.so.1");
        write_bytes(&sys_openal_64, b"system openal 64");
        write_bytes(&sys_openal_32, b"system openal 32");

        // 1. 64-bit LWJGL 2 replaces libopenal64.so with a symlink and leaves no temp file
        let natives_64 = temp.path().join("natives_64");
        write_bytes(&natives_64.join("liblwjgl64.so"), b"bundled lwjgl64");
        write_bytes(&natives_64.join("libopenal64.so"), b"bundled openal64");
        write_bytes(&natives_64.join("libopenal.so"), b"bundled openal32");

        let libs_64 = SystemNativeLibs {
            libs: BTreeMap::from([(NativeLibKind::OpenAl, sys_openal_64.clone())]),
        };
        libs_64.apply_lwjgl2_overrides(&natives_64, true);

        let target_64 = natives_64.join("libopenal64.so");
        assert!(
            fs::symlink_metadata(&target_64)
                .expect("target64 metadata")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_link(&target_64).expect("read target64 symlink"),
            sys_openal_64
        );
        assert!(!natives_64.join(".libopenal64.so.tmp").exists());
        assert!(
            !fs::symlink_metadata(natives_64.join("libopenal.so"))
                .expect("openal32 metadata")
                .file_type()
                .is_symlink()
        );

        // 2. 32-bit LWJGL 2 replaces libopenal.so and leaves libopenal64.so untouched
        let natives_32 = temp.path().join("natives_32");
        write_bytes(&natives_32.join("liblwjgl64.so"), b"bundled lwjgl64");
        write_bytes(&natives_32.join("libopenal64.so"), b"bundled openal64");
        write_bytes(&natives_32.join("libopenal.so"), b"bundled openal32");

        let libs_32 = SystemNativeLibs {
            libs: BTreeMap::from([(NativeLibKind::OpenAl, sys_openal_32.clone())]),
        };
        libs_32.apply_lwjgl2_overrides(&natives_32, false);

        let target_32 = natives_32.join("libopenal.so");
        assert!(
            fs::symlink_metadata(&target_32)
                .expect("target32 metadata")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_link(&target_32).expect("read target32 symlink"),
            sys_openal_32
        );
        assert!(!natives_32.join(".libopenal.so.tmp").exists());
        assert!(
            !fs::symlink_metadata(natives_32.join("libopenal64.so"))
                .expect("openal64 metadata")
                .file_type()
                .is_symlink()
        );

        // 3. LWJGL 3 layout (no liblwjgl64.so) is untouched
        let natives_lwjgl3 = temp.path().join("natives_lwjgl3");
        write_bytes(&natives_lwjgl3.join("liblwjgl.so"), b"lwjgl3");
        write_bytes(&natives_lwjgl3.join("libopenal.so"), b"lwjgl3 openal");
        libs_32.apply_lwjgl2_overrides(&natives_lwjgl3, false);
        assert!(
            !fs::symlink_metadata(natives_lwjgl3.join("libopenal.so"))
                .expect("lwjgl3 openal metadata")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(natives_lwjgl3.join("libopenal.so")).expect("read lwjgl3 openal"),
            b"lwjgl3 openal"
        );

        // 4. Missing system OpenAL or missing target file does nothing
        let natives_missing = temp.path().join("natives_missing");
        write_bytes(&natives_missing.join("liblwjgl64.so"), b"bundled lwjgl64");
        libs_64.apply_lwjgl2_overrides(&natives_missing, true);
        assert!(!natives_missing.join("libopenal64.so").exists());

        write_bytes(&natives_missing.join("libopenal64.so"), b"bundled openal64");
        SystemNativeLibs::default().apply_lwjgl2_overrides(&natives_missing, true);
        assert!(
            !fs::symlink_metadata(natives_missing.join("libopenal64.so"))
                .expect("untouched openal64 metadata")
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn test_detect_gcompat_in_dirs_priority_and_filtering() {
        let temp = TempDirGuard::create_in_temp("native-libs-gcompat").expect("create temp dir");
        let dir1 = temp.path().join("dir1");
        let dir2 = temp.path().join("dir2");
        fs::create_dir_all(&dir1).expect("create dir1");
        fs::create_dir_all(&dir2).expect("create dir2");

        let x64_elf = make_elf_header(ELFCLASS64, ELFDATA2LSB, ET_DYN, EM_X86_64);
        let i386_elf = make_elf_header(ELFCLASS32, ELFDATA2LSB, ET_DYN, EM_386);
        let aarch64_elf = make_elf_header(ELFCLASS64, ELFDATA2LSB, ET_DYN, EM_AARCH64);

        // 1. Empty directories and unknown architecture return None
        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(
                &[dir1.clone(), dir2.clone()],
                Some(Arch::X64),
                true
            ),
            None
        );

        // 2. Priority: libgcompat.so.0 in dir1 wins over libgcompat.so in dir1 and dir2
        let expected_v0 = dir1.join("libgcompat.so.0");
        write_bytes(&expected_v0, &x64_elf);
        write_bytes(&dir1.join("libgcompat.so"), &x64_elf);
        write_bytes(&dir2.join("libgcompat.so.0"), &x64_elf);

        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(
                &[dir1.clone(), dir2.clone()],
                Some(Arch::X64),
                true
            ),
            Some(expected_v0)
        );
        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(&[dir1.clone(), dir2.clone()], None, true),
            None
        );

        // 3. Filtering: skips decoy dir, non-ELF text file, and incompatible arch/bitness;
        // falls back to compatible libgcompat.so in later directory.
        let filter_dir1 = temp.path().join("filter_dir1");
        let filter_dir2 = temp.path().join("filter_dir2");
        fs::create_dir_all(filter_dir1.join("libgcompat.so.0")).expect("create decoy dir");
        write_bytes(&filter_dir1.join("libgcompat.so"), b"not an elf");
        write_bytes(&filter_dir2.join("libgcompat.so.0"), &i386_elf);
        let fallback_so = filter_dir2.join("libgcompat.so");
        write_bytes(&fallback_so, &x64_elf);

        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(
                &[filter_dir1.clone(), filter_dir2.clone()],
                Some(Arch::X64),
                true
            ),
            Some(fallback_so)
        );

        // 4. 32-bit x86 matches the i386 libgcompat.so.0
        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(
                &[filter_dir1, filter_dir2.clone()],
                Some(Arch::X64),
                false
            ),
            Some(filter_dir2.join("libgcompat.so.0"))
        );

        // 5. aarch64 matches only aarch64 ELF
        let arm_dir = temp.path().join("arm_dir");
        let arm_gcompat = arm_dir.join("libgcompat.so.0");
        write_bytes(&arm_gcompat, &aarch64_elf);
        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(
                std::slice::from_ref(&arm_dir),
                Some(Arch::X64),
                true
            ),
            None
        );
        assert_eq!(
            SystemNativeLibs::detect_gcompat_in_dirs(&[arm_dir], Some(Arch::Aarch64), true),
            Some(arm_gcompat)
        );
    }
}
