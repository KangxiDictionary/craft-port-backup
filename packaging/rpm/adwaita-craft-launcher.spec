%global debug_package %{nil}

Name:           adwaita-craft-launcher
Version:        0.1.1
Release:        1%{?dist}
Summary:        Native GNOME-style Minecraft launcher

License:        GPL-3.0-or-later
URL:            https://github.com/acl-project/acl
Source0:        acl-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel >= 4.22
BuildRequires:  libadwaita-devel >= 1.9
BuildRequires:  glib2-devel
BuildRequires:  openssl-devel
BuildRequires:  libxml2
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

Requires:       gtk4 >= 4.22
Requires:       libadwaita >= 1.9
Requires:       hicolor-icon-theme
Recommends:     (gnome-keyring or kf6-kwallet or keepassxc)

%description
Adwaita Craft Launcher (ACL) is a native GNOME-style Minecraft launcher built
with GTK 4, libadwaita, and Relm4, featuring non-blocking downloads, a strict
single-window interface, Wayland and tiling WM friendliness, and secure keyring
credential storage.

%prep
%autosetup -n acl-%{version}

%build
cargo build --release --locked -p acl-gui

%install
install -Dm755 target/release/%{name} %{buildroot}%{_bindir}/%{name}
install -Dm644 data/io.github.acl_project.AdwaitaCraftLauncher.desktop \
    %{buildroot}%{_datadir}/applications/io.github.acl_project.AdwaitaCraftLauncher.desktop
install -Dm644 data/io.github.acl_project.AdwaitaCraftLauncher.metainfo.xml \
    %{buildroot}%{_datadir}/metainfo/io.github.acl_project.AdwaitaCraftLauncher.metainfo.xml
install -Dm644 assets/icons/launcher.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.acl_project.AdwaitaCraftLauncher.svg

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/io.github.acl_project.AdwaitaCraftLauncher.desktop
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/io.github.acl_project.AdwaitaCraftLauncher.metainfo.xml

%files
%license LICENSE
%{_bindir}/%{name}
%{_datadir}/applications/io.github.acl_project.AdwaitaCraftLauncher.desktop
%{_datadir}/metainfo/io.github.acl_project.AdwaitaCraftLauncher.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.acl_project.AdwaitaCraftLauncher.svg

%changelog
* Wed Dec 02 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.1.1-1
- Add support for custom CurseForge API keys
* Tue Dec 01 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.1.0-1
- Initial preview release