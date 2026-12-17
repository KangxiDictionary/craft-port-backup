%global debug_package %{nil}

Name:           craft-port
Version:        0.3.2
Release:        1%{?dist}
Summary:        Native GNOME Minecraft launcher

License:        GPL-3.0-or-later
URL:            https://github.com/craftportapp/craft-port
Source0:        craft-port-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel >= 4.18
BuildRequires:  libadwaita-devel >= 1.7
BuildRequires:  glib2-devel
BuildRequires:  openssl-devel
BuildRequires:  libxml2
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

Requires:       gtk4 >= 4.18
Requires:       libadwaita >= 1.7
Requires:       hicolor-icon-theme
Recommends:     (gnome-keyring or kf6-kwallet or keepassxc)

%description
Craft Port is a native GNOME Minecraft launcher built
with GTK 4, libadwaita, and Relm4, featuring non-blocking downloads, a strict
single-window interface, Wayland and tiling WM friendliness, and secure keyring
credential storage.

%prep
%autosetup -n craft-port-%{version}

%build
cargo build --release --locked -p craftport-gui

%install
install -Dm755 target/release/%{name} %{buildroot}%{_bindir}/%{name}
install -Dm644 data/io.github.craftportapp.CraftPort.desktop \
    %{buildroot}%{_datadir}/applications/io.github.craftportapp.CraftPort.desktop
install -Dm644 data/io.github.craftportapp.CraftPort.metainfo.xml \
    %{buildroot}%{_datadir}/metainfo/io.github.craftportapp.CraftPort.metainfo.xml
install -Dm644 assets/icons/launcher.svg \
    %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.craftportapp.CraftPort.svg

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/io.github.craftportapp.CraftPort.desktop
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/io.github.craftportapp.CraftPort.metainfo.xml

%files
%license LICENSE
%{_bindir}/%{name}
%{_datadir}/applications/io.github.craftportapp.CraftPort.desktop
%{_datadir}/metainfo/io.github.craftportapp.CraftPort.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.craftportapp.CraftPort.svg

%changelog
* Fri Dec 18 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.3.2-1
- See release notes: https://github.com/craftportapp/craft-port/releases/tag/v0.3.2
* Sat Dec 12 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.3.1-1
- See release notes: https://github.com/craftportapp/craft-port/releases/tag/v0.3.1
* Fri Dec 11 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.3.0-1
- See release notes: https://github.com/craftportapp/craft-port/releases/tag/v0.3.0
* Mon Dec 09 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.2.1-1
- See release notes: https://github.com/craftportapp/craft-port/releases/tag/v0.2.1
* Sat Dec 05 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.2.0-1
- See release notes: https://github.com/craftportapp/craft-port/releases/tag/v0.2.0
* Wed Dec 02 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.1.1-1
- Add support for custom CurseForge API keys
* Tue Dec 01 2026 zhenyan121 <104683324+zhenyan121@users.noreply.github.com> - 0.1.0-1
- Initial preview release
