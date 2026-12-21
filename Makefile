# Luch's desktop integrations for packagers: none of these targets builds Rust (docs/building.md, "For packagers").
#
#   make install-gnome-extension DESTDIR=… PREFIX=/usr   GNOME Shell's extension, for everyone (gnome-shell-extension-luch)
#   make install-plasmoid        DESTDIR=… PREFIX=/usr   KDE Plasma's widget, for everyone (plasma-applet-luch)
#   make install-nautilus        DESTDIR=… PREFIX=/usr   GNOME Files' menu (needs nautilus-python)
#   make install-dolphin         DESTDIR=… PREFIX=/usr   Dolphin's menu
#   make install-phosh           DESTDIR=… PREFIX=/usr   Phosh's tile (meson; GTK 3, json-glib)
#   make install-integrations    DESTDIR=… PREFIX=/usr   Luch's own copies of all but Phosh's, which the window installs
#                                                        for one person: share/luch/integrations, in the main package
#   make dist-integrations                               the release's .shell-extension.zip and .plasmoid
#   make po                                              after changing a text or a translation: the templates, the
#                                                        .po files merged with them, the .mo files the folders ship
#                                                        (GNOME's in its locale/, KDE's in contents/locale/; GNU gettext)
#
# SPDX-License-Identifier: GPL-3.0-or-later

PREFIX ?= /usr/local
DATADIR ?= $(PREFIX)/share
LIBDIR ?= $(PREFIX)/lib
DESTDIR ?=
INSTALL ?= install

UUID := luch@toxblh.github.io
PLASMOID := toxblh.luch.panel
EXT_SRC := gnome-extension/$(UUID)
PLASMOID_SRC := packaging/plasmoid
FM_SRC := contrib/file-managers

EXTENSIONS_DIR ?= $(DATADIR)/gnome-shell/extensions
PLASMOIDS_DIR ?= $(DATADIR)/plasma/plasmoids
INTEGRATIONS_DIR ?= $(DATADIR)/luch/integrations

.PHONY: install-gnome-extension install-plasmoid install-nautilus install-dolphin install-phosh \
	install-integrations dist-integrations check-integrations po

# A folder copied as it is: files 644, folders 755 (the extension's and the widget's scripts are read, not run, but
# for the widget's luchctl.sh).
define copy_tree
	cd $(1) && find . -type d -exec $(INSTALL) -d -m755 "$(2)/{}" \; && \
		find . -type f ! -name '*.sh' -exec $(INSTALL) -m644 "{}" "$(2)/{}" \; && \
		find . -type f -name '*.sh' -exec $(INSTALL) -m755 "{}" "$(2)/{}" \;
endef

install-gnome-extension:
	$(INSTALL) -d "$(DESTDIR)$(EXTENSIONS_DIR)/$(UUID)"
	$(call copy_tree,$(EXT_SRC),$(abspath $(DESTDIR)$(EXTENSIONS_DIR)/$(UUID)))
	# Settings, once the extension has them: compiled where GNOME Shell reads them. Its translations come compiled in
	# its locale/ (`make po`), where Extension.initTranslations() looks first.
	if [ -d "$(DESTDIR)$(EXTENSIONS_DIR)/$(UUID)/schemas" ]; then \
		glib-compile-schemas "$(DESTDIR)$(EXTENSIONS_DIR)/$(UUID)/schemas"; fi

install-plasmoid:
	$(INSTALL) -d "$(DESTDIR)$(PLASMOIDS_DIR)/$(PLASMOID)"
	$(INSTALL) -m644 $(PLASMOID_SRC)/metadata.json "$(DESTDIR)$(PLASMOIDS_DIR)/$(PLASMOID)/metadata.json"
	$(INSTALL) -d "$(DESTDIR)$(PLASMOIDS_DIR)/$(PLASMOID)/contents"
	$(call copy_tree,$(PLASMOID_SRC)/contents,$(abspath $(DESTDIR)$(PLASMOIDS_DIR)/$(PLASMOID)/contents))

install-nautilus:
	$(INSTALL) -Dm644 $(FM_SRC)/nautilus/luch.py "$(DESTDIR)$(DATADIR)/nautilus-python/extensions/luch.py"

install-dolphin:
	# Plasma 6 reads kio/servicemenus and wants them executable.
	for f in $(FM_SRC)/dolphin/*.desktop; do \
		$(INSTALL) -Dm755 $$f "$(DESTDIR)$(DATADIR)/kio/servicemenus/$$(basename $$f)"; done

install-phosh:
	meson setup phosh-build phosh-plugin --prefix=$(PREFIX) --libdir=$(LIBDIR) --buildtype=release
	meson compile -C phosh-build
	DESTDIR=$(DESTDIR) meson install -C phosh-build --no-rebuild

# The same layout as install.sh writes into ~/.local/share/luch/integrations (luch-integrations' Env::shipped).
install-integrations:
	$(MAKE) install-gnome-extension EXTENSIONS_DIR=$(INTEGRATIONS_DIR)/gnome-shell
	$(MAKE) install-plasmoid PLASMOIDS_DIR=$(INTEGRATIONS_DIR)/plasma
	$(INSTALL) -Dm644 $(FM_SRC)/nautilus/luch.py "$(DESTDIR)$(INTEGRATIONS_DIR)/nautilus/luch.py"
	for f in $(FM_SRC)/dolphin/*.desktop; do \
		$(INSTALL) -Dm644 $$f "$(DESTDIR)$(INTEGRATIONS_DIR)/dolphin/$$(basename $$f)"; done

dist-integrations:
	rm -f "$(UUID).shell-extension.zip" luch-kde-plasmoid.plasmoid
	cd $(EXT_SRC) && zip -qr "$(CURDIR)/$(UUID).shell-extension.zip" .
	cd $(PLASMOID_SRC) && zip -qr "$(CURDIR)/luch-kde-plasmoid.plasmoid" metadata.json contents

# The translations (gnome-extension/po, packaging/plasmoid/translate): one .po file a language, listed in LINGUAS.
# The compiled .mo files are kept in the folders, so that every copy of them (install.sh, the zip, packages, luchd's
# own installs) has them without gettext; gnome-extension/tests/po.test.mjs checks they are up to date.
EXT_PO := gnome-extension/po
PLASMOID_PO := $(PLASMOID_SRC)/translate
XGETTEXT_JS := xgettext -L JavaScript --from-code=UTF-8 --add-location=file --sort-by-file
po:
	$(XGETTEXT_JS) -k_ -kngettext:1,2 -kpgettext:1c,2 --package-name=luch -o $(EXT_PO)/$(UUID).pot $(EXT_SRC)/*.js
	$(XGETTEXT_JS) -ki18n:1 -ki18nc:1c,2 -ki18np:1,2 -k_ -kpgettext:1c,2 --package-name=plasma_applet_$(PLASMOID) \
		-o $(PLASMOID_PO)/template.pot $(PLASMOID_SRC)/contents/ui/main.qml $(PLASMOID_SRC)/contents/ui/plain.mjs
	for l in $$(cat $(EXT_PO)/LINGUAS); do \
		msgmerge -q --no-fuzzy-matching -U --backup=none $(EXT_PO)/$$l.po $(EXT_PO)/$(UUID).pot && \
		$(INSTALL) -d $(EXT_SRC)/locale/$$l/LC_MESSAGES && \
		msgfmt -c -o $(EXT_SRC)/locale/$$l/LC_MESSAGES/$(UUID).mo $(EXT_PO)/$$l.po || exit 1; done
	for l in $$(cat $(PLASMOID_PO)/LINGUAS); do \
		msgmerge -q --no-fuzzy-matching -U --backup=none $(PLASMOID_PO)/$$l.po $(PLASMOID_PO)/template.pot && \
		$(INSTALL) -d $(PLASMOID_SRC)/contents/locale/$$l/LC_MESSAGES && \
		msgfmt -c -o $(PLASMOID_SRC)/contents/locale/$$l/LC_MESSAGES/plasma_applet_$(PLASMOID).mo $(PLASMOID_PO)/$$l.po \
		|| exit 1; done

# Every target into a throwaway root, and what each must hold.
check-integrations:
	rm -rf .check-root && $(MAKE) install-gnome-extension install-plasmoid install-nautilus install-dolphin \
		install-integrations DESTDIR=$(CURDIR)/.check-root PREFIX=/usr
	test -f .check-root/usr/share/gnome-shell/extensions/$(UUID)/metadata.json
	test -f .check-root/usr/share/gnome-shell/extensions/$(UUID)/extension.js
	test -f .check-root/usr/share/plasma/plasmoids/$(PLASMOID)/metadata.json
	test -f .check-root/usr/share/plasma/plasmoids/$(PLASMOID)/contents/ui/main.qml
	test -x .check-root/usr/share/plasma/plasmoids/$(PLASMOID)/contents/code/luchctl.sh
	test -f .check-root/usr/share/gnome-shell/extensions/$(UUID)/locale/ru/LC_MESSAGES/$(UUID).mo
	test -f .check-root/usr/share/plasma/plasmoids/$(PLASMOID)/contents/locale/uk/LC_MESSAGES/plasma_applet_$(PLASMOID).mo
	test -f .check-root/usr/share/luch/integrations/gnome-shell/$(UUID)/locale/uk/LC_MESSAGES/$(UUID).mo
	test -f .check-root/usr/share/nautilus-python/extensions/luch.py
	test -x .check-root/usr/share/kio/servicemenus/luch-show.desktop
	test -f .check-root/usr/share/luch/integrations/gnome-shell/$(UUID)/metadata.json
	test -f .check-root/usr/share/luch/integrations/plasma/$(PLASMOID)/contents/ui/main.qml
	test -f .check-root/usr/share/luch/integrations/nautilus/luch.py
	test -f .check-root/usr/share/luch/integrations/dolphin/luch-present.desktop
	diff -r $(EXT_SRC) .check-root/usr/share/gnome-shell/extensions/$(UUID)
	rm -rf .check-root
	@echo "every install target holds what it should"
