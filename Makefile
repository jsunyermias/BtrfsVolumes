# Build and install btrfs Volumes.
#   make                     build (release) and compile the translations
#   make check               run the tests and check the translations
#   make install             install under PREFIX (default /usr/local)
#   make uninstall
# Packages: make PREFIX=/usr && make install PREFIX=/usr DESTDIR="$pkgdir"
# PREFIX, LIBEXECDIR and LOCALEDIR are built into the program: give the same
# values to make and to make install.

PREFIX ?= /usr/local
BINDIR ?= $(PREFIX)/bin
LIBEXECDIR ?= $(PREFIX)/libexec
DATADIR ?= $(PREFIX)/share
LOCALEDIR ?= $(DATADIR)/locale
# polkit only reads /usr/share and /etc: a local install uses /etc
ifeq ($(PREFIX),/usr)
POLKITDIR ?= $(DATADIR)/polkit-1/actions
else
POLKITDIR ?= /etc/polkit-1/actions
endif
CARGO ?= cargo
CARGOFLAGS ?= --locked
# release, or debug for quick development builds
PROFILE ?= release

APP := btrfs-gtk
ID := io.github.jsunyermias.BtrfsVolumes
HELPER := btrfs-volumes-admin
CARGO_PROFILE := $(if $(filter release,$(PROFILE)),--release,)

all: program build/$(HELPER) build/$(ID).admin.policy translations

program:
	LIBEXECDIR=$(LIBEXECDIR) LOCALEDIR=$(LOCALEDIR) $(CARGO) build $(CARGO_PROFILE) $(CARGOFLAGS)
	mkdir -p build
	echo '$(PROFILE) $(LIBEXECDIR) $(LOCALEDIR)' > build/paths

build/$(HELPER): program
	mkdir -p build
	target/$(PROFILE)/$(APP) --print-admin-helper > $@
	bash -n $@

build/$(ID).admin.policy: data/$(ID).admin.policy.in program
	mkdir -p build
	sed 's|@LIBEXECDIR@|$(LIBEXECDIR)|g' $< > $@

translations:
	python3 tools/build-languages.py build/locale

check: translations
	$(CARGO) test $(CARGOFLAGS)

verify-build:
	@test "$$(cat build/paths 2>/dev/null)" = '$(PROFILE) $(LIBEXECDIR) $(LOCALEDIR)' || \
		{ echo 'Built for other paths: run make with the same PREFIX (and PROFILE) first' >&2; exit 1; }

install-permissions: verify-build
	install -Dm755 build/$(HELPER) $(DESTDIR)$(LIBEXECDIR)/$(HELPER)
	install -Dm644 build/$(ID).admin.policy $(DESTDIR)$(POLKITDIR)/$(ID).admin.policy

install: install-permissions
	install -Dm755 target/$(PROFILE)/$(APP) $(DESTDIR)$(BINDIR)/$(APP)
	install -Dm644 data/$(ID).desktop $(DESTDIR)$(DATADIR)/applications/$(ID).desktop
	install -Dm644 data/$(ID).metainfo.xml $(DESTDIR)$(DATADIR)/metainfo/$(ID).metainfo.xml
	cd data/icons && find hicolor -type f -exec install -Dm644 {} $(DESTDIR)$(DATADIR)/icons/{} \;
	cd build/locale && find . -name '$(APP).mo' -exec install -Dm644 {} $(DESTDIR)$(LOCALEDIR)/{} \;

uninstall: verify-build
	rm -f $(DESTDIR)$(BINDIR)/$(APP) $(DESTDIR)$(LIBEXECDIR)/$(HELPER)
	rm -f $(DESTDIR)$(POLKITDIR)/$(ID).admin.policy
	rm -f $(DESTDIR)$(DATADIR)/applications/$(ID).desktop $(DESTDIR)$(DATADIR)/metainfo/$(ID).metainfo.xml
	cd data/icons && find hicolor -type f -exec rm -f $(DESTDIR)$(DATADIR)/icons/{} \;
	rm -f $(DESTDIR)$(LOCALEDIR)/*/LC_MESSAGES/$(APP).mo

clean:
	rm -rf build
	$(CARGO) clean

.PHONY: all program translations check verify-build install-permissions install uninstall clean

# Run the development build without changing the installed app's preferences.
preview:
	$(MAKE) PROFILE=debug all
	mkdir -p .preview/$(APP)/locales
	cp -R build/locale/. .preview/$(APP)/locales/
	XDG_CONFIG_HOME="$(CURDIR)/.preview" CHECKPOINTS_PREVIEW=1 target/debug/$(APP) $(ARGS)

.PHONY: preview
