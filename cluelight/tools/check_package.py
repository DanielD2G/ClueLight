"""Check that a packaged ClueLight names nothing of stock Rubylight's.

ClueLight is built from Rubylight's tree and keeps Rubylight's executable names, so what keeps
an installed stock Rubylight safe is that the setup and the binaries carry ClueLight's
identity (rust/core/session/src/cluelight_identity.rs) and none of stock's. CI runs this
on the package that rust/build.ps1 -Package makes:

    python cluelight/tools/check_package.py <target>/butterpollo-rust-release

It fails, listing every problem, when:
- the launcher is not "Start ClueLight.exe", or "Start Rubylight.exe" is still there;
- a shipped program's version information does not name ClueLight as its product and company;
- the setup (which installs, replaces and uninstalls) names one of stock Rubylight's services,
  keys, files or names, or lacks one of ClueLight's;
- the setup names one of the names ClueLight had before its rename.
"""
import pathlib
import re
import sys

PROGRAMS = ('butterpollo.exe', 'butterpollo-service.exe', 'Start ClueLight.exe', 'butterpollo-setup.exe')
SETUP = 'butterpollo-setup.exe'
# What only stock Rubylight calls its own. ApolloService is not here: Apollo and Vibepollo use it
# too, and the setup replaces them; it acts on that service only when it does not run stock's
# program (rust/setup/src/cluelight_owner.rs).
STOCK = (
    'RubylightService',
    'SOFTWARE\\Rubylight',
    'Rubylight local console',
    'Start Rubylight.exe',
    'Start Butterpollo.exe',
    'Rubylight.lnk',
    'Butterpollo.lnk',
    'ButterpolloRust',
)
# What the setup must carry, so the check above is not passed by a setup that names nothing.
OURS = (
    'SOFTWARE\\Clue\\ClueLight',
    'ClueLightBeside',
    'ClueLight local console',
    'Start ClueLight.exe',
)
# ClueLight's names before its rename, when the product was still called ClueHost. No
# installation ever used them, so the setup has no reason to name them. The C++ ClueHost's own
# names (Uninstall\ClueHost, ClueHostService, its firewall rules) are not here: the setup
# replaces that host and must name them.
RETIRED = (
    'SOFTWARE\\Clue\\ClueHost',
    'ClueHostBeside',
    'ClueHost2',
    'ClueHost Streaming',
    'ClueHost local console',
    'Start ClueHost.exe',
)


def forms(text):
    """The bytes `text` can be stored as in a program: UTF-8 and UTF-16LE."""
    return (text.encode('utf-8'), text.encode('utf-16-le'))


def contains(data, text):
    return any(form in data for form in forms(text))


def version_values(data, key):
    """Every UTF-16 string that follows `key` as a StringFileInfo value would. A program may hold
    the key's text elsewhere too (butterpollo.exe reads Windows' own ProductName), so the
    version resource's value is one of these."""
    pattern = re.escape(key.encode('utf-16-le')) + rb'(?:\x00\x00)+((?:[^\x00]\x00)+)\x00\x00'
    return [match[1].decode('utf-16-le', 'replace') for match in re.finditer(pattern, data)]


def problems(root):
    found = []
    if not (root / 'Start ClueLight.exe').is_file():
        found.append('Start ClueLight.exe is missing')
    if (root / 'Start Rubylight.exe').exists():
        found.append('Start Rubylight.exe is still packaged')
    for name in PROGRAMS:
        path = root / name
        if not path.is_file():
            found.append(f'{name} is missing')
            continue
        data = path.read_bytes()
        for key in ('ProductName', 'CompanyName'):
            values = version_values(data, key)
            if 'ClueLight' not in values or 'Rubylight' in values:
                found.append(f'{name}: {key} is {values!r}, not ClueLight')
    setup = root / SETUP
    if setup.is_file():
        data = setup.read_bytes()
        found += [f'{SETUP} names stock Rubylight\'s {text!r}' for text in STOCK if contains(data, text)]
        found += [f'{SETUP} lacks ClueLight\'s {text!r}' for text in OURS if not contains(data, text)]
        found += [f'{SETUP} names the retired {text!r}' for text in RETIRED if contains(data, text)]
    return found


def main(argv):
    if len(argv) != 2:
        print(__doc__.strip().splitlines()[0], file=sys.stderr)
        print(f'usage: {argv[0]} <package folder>', file=sys.stderr)
        return 2
    found = problems(pathlib.Path(argv[1]))
    for problem in found:
        print(f'error: {problem}', file=sys.stderr)
    if not found:
        print('the package names ClueLight and nothing of stock Rubylight\'s')
    return 1 if found else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
