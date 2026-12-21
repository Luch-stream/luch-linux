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

# The words in each language of po/, from the catalogs this build compiles (po/<lang>/LC_MESSAGES).
foreach lang : ['ru', 'uk']
  lang_env = environment()
  # A real locale of the language: gettext ignores LANGUAGE in C and C.UTF-8 (CI generates these).
  lang_env.set('LC_ALL', {'ru': 'ru_RU.UTF-8', 'uk': 'uk_UA.UTF-8'}[lang])
  lang_env.set('LANGUAGE', lang)
  lang_env.set('LUCH_TEST_LANG', lang)
  lang_env.set('LUCH_LOCALEDIR', meson.project_build_root() / 'po')
  test('tile-' + lang, test_tile, env: lang_env, protocol: 'tap', args: ['--tap', '-p', '/luch/tile/words'],
       depends: po_targets[0])
endforeach

# Every language has the template's words with the same printf arguments, and the template has the code's words.
python = find_program('python3')
test('po', python, args: [files('check-po.py'), meson.project_source_root()])

# Needs a display: run under xvfb-run (CI does); skipped without one.
test_plugin = executable(
  'test-plugin',
  'test-plugin.c',
  c_args: ['-DPLUGIN_DIR="@0@"'.format(meson.project_build_root())],
  dependencies: [glib_dep, gio_dep, gtk_dep],
)
test('plugin', test_plugin, env: test_env, depends: plugin, timeout: 60)
