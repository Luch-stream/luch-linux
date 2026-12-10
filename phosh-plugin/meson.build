# Luch in Phosh's quick settings: a plugin Phosh loads (docs in docs/usage.md, "Phosh").
# SPDX-License-Identifier: GPL-3.0-or-later
project(
  'phosh-plugin-luch',
  'c',
  license: 'GPL-3.0-or-later',
  meson_version: '>= 0.62',
  default_options: ['warning_level=2', 'c_std=gnu11'],
)

gnome = import('gnome')

glib_dep = dependency('glib-2.0', version: '>= 2.70')
gio_dep = dependency('gio-unix-2.0', version: '>= 2.70')
gmodule_dep = dependency('gmodule-2.0', version: '>= 2.70')
json_dep = dependency('json-glib-1.0', version: '>= 1.6')
gtk_dep = dependency('gtk+-3.0', version: '>= 3.24')

add_project_arguments(
  '-Wno-unused-parameter',
  '-Wno-missing-field-initializers',
  language: 'c',
)

# Where Phosh looks for plugins: what its phosh-plugins.pc says, else lib/phosh/plugins (Phosh's own default).
plugins_dir = get_option('plugins_dir')
if plugins_dir == ''
  phosh_plugins = dependency('phosh-plugins', required: false)
  if phosh_plugins.found()
    plugins_dir = phosh_plugins.get_variable(pkgconfig: 'quick_setting_plugins_dir')
  else
    plugins_dir = get_option('prefix') / get_option('libdir') / 'phosh' / 'plugins'
  endif
endif

name = 'luch-quick-setting'

tile_lib = static_library(
  'luch-tile',
  'src/luch-tile.c',
  dependencies: [glib_dep, json_dep],
  pic: true,
)

resources = gnome.compile_resources(
  'luch-resources',
  'data/luch.gresource.xml',
  source_dir: 'data',
  c_name: 'luch',
)

plugin = shared_module(
  'phosh-plugin-' + name,
  'src/phosh-plugin-luch.c',
  'src/luch-quick-setting.c',
  resources,
  c_args: [
    '-DG_LOG_DOMAIN="phosh-plugin-@0@"'.format(name),
    '-DPLUGIN_NAME="@0@"'.format(name),
  ],
  link_with: tile_lib,
  dependencies: [glib_dep, gio_dep, gmodule_dep, json_dep, gtk_dep],
  install: true,
  install_dir: plugins_dir,
)

conf = configuration_data()
conf.set('name', name)
conf.set('plugins_dir', plugins_dir)
configure_file(
  input: 'data/luch-quick-setting.plugin.in',
  output: name + '.plugin',
  configuration: conf,
  install: true,
  install_dir: plugins_dir,
)

if get_option('tests')
  subdir('tests')
endif

summary({'plugins_dir': plugins_dir})
