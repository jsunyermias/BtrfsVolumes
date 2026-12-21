# RPM package of btrfs Volumes. Builds from the release archive of the tag;
# the release workflow (.github/workflows/packages.yml) puts it in SOURCES.
Name:           btrfs-volumes
Version:        0.1.0
Release:        1%{?dist}
Summary:        Btrfs status and maintenance: scrub, balance, subvolumes and devices
License:        GPL-3.0-or-later
URL:            https://github.com/jsunyermias/BtrfsVolumes
Source0:        https://github.com/jsunyermias/BtrfsVolumes/archive/v%{version}/BtrfsVolumes-%{version}.tar.gz

BuildRequires:  cargo >= 1.92
BuildRequires:  rust >= 1.92
BuildRequires:  gcc
BuildRequires:  make
BuildRequires:  gettext
BuildRequires:  python3
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
Requires:       gtk4 >= 4.14
Requires:       libadwaita >= 1.5
Requires:       btrfs-progs
Requires:       bash
Requires:       polkit
Requires:       systemd

%description
Btrfs status and maintenance: scrub, balance, subvolumes and devices. A GNOME application; administrative operations go through
a Polkit helper.

# Cargo builds an already stripped binary
%global debug_package %{nil}

%prep
%autosetup -n BtrfsVolumes-%{version}

%build
%make_build PREFIX=%{_prefix} LIBEXECDIR=%{_libexecdir} LOCALEDIR=%{_datadir}/locale

%install
%make_install PREFIX=%{_prefix} LIBEXECDIR=%{_libexecdir} LOCALEDIR=%{_datadir}/locale
%find_lang btrfs-gtk

%files -f btrfs-gtk.lang
%license LICENSE
%doc README.md
%{_bindir}/btrfs-gtk
%{_libexecdir}/btrfs-volumes-admin
%{_datadir}/polkit-1/actions/io.github.jsunyermias.BtrfsVolumes.admin.policy
%{_datadir}/applications/io.github.jsunyermias.BtrfsVolumes.desktop
%{_datadir}/metainfo/io.github.jsunyermias.BtrfsVolumes.metainfo.xml
%{_datadir}/icons/hicolor/*/*/*.*

%changelog
* Mon Dec 21 2026 jsunyermias - 0.1.0-1
- First release
