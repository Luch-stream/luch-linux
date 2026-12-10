test_env = environment()
test_env.set('LANGUAGE', 'en')
test_env.set('LC_ALL', 'C.UTF-8')

test_tile = executable(
  'test-tile',
  'test-tile.c',
  c_args: [
    '-DTILE_CASES="@0@"'.format(meson.current_source_dir() / 'tile-cases.json'),
    '-DPROBLEMS="@0@"'.format(meson.current_source_dir() / '../../gnome-extension/tests/problems.json'),
  ],
  link_with: tile_lib,
  include_directories: include_directories('../src'),
  dependencies: [glib_dep, json_dep],
)
test('tile', test_tile, env: test_env, protocol: 'tap', args: ['--tap'])

# Needs a display: run under xvfb-run (CI does); skipped without one.
test_plugin = executable(
  'test-plugin',
  'test-plugin.c',
  c_args: ['-DPLUGIN_DIR="@0@"'.format(meson.project_build_root())],
  dependencies: [glib_dep, gio_dep, gtk_dep],
)
test('plugin', test_plugin, env: test_env, depends: plugin, timeout: 60)
