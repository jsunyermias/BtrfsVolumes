#!/usr/bin/env python3
"""Extract this project's gettext calls without requiring a Rust-aware xgettext."""
import argparse
import json
import re
from collections import defaultdict
from pathlib import Path

TOKEN = re.compile(r'//[^\n]*|/\*|(?:br|r)(?P<hash>\#*)"|(?:b|c)?"|(?:b)?\'(?:\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)|[^\'\\\n])\'|[A-Za-z_][A-Za-z0-9_]*|\S', re.S)


def tokens(source):
    i = 0
    while match := TOKEN.search(source, i):
        a, b = match.span()
        token = match.group()
        i = b
        if token.startswith('//'):
            continue
        if token == '/*':
            nest = 1
            while nest:
                end = re.search(r'/\*|\*/', source[i:])
                if not end:
                    raise ValueError('Unclosed block comment')
                i += end.end()
                nest += 1 if end.group() == '/*' else -1
            continue
        if token.endswith('"'):
            if token.startswith(('r', 'br')):
                end = '"' + match.group('hash')
                i = source.index(end, i) + len(end)
            else:
                j = i
                while j < len(source):
                    if source[j] == '\\':
                        j += 2
                    elif source[j] == '"':
                        j += 1
                        break
                    else:
                        j += 1
                i = j
            yield a, source[a:i]
            continue
        yield a, token


def string_literal(token):
    if not token.startswith('"'):
        return None
    token = re.sub(r'\\\r?\n[ \t\r\n]*', '', token)
    return json.loads(token)


def extract(root):
    # (context, msgid, plural) -> source references
    messages = defaultdict(set)
    for path in sorted((root / 'src').rglob('*.rs')):
        source = path.read_text()
        ts = list(tokens(source))
        for i, (offset, name) in enumerate(ts):
            if name not in {'tr', 'mark', 'trc', 'trn', 'trf', 'trnf', 'pgettext'}:
                continue
            j = i + 1
            if j < len(ts) and ts[j][1] == '!':
                j += 1
            if j + 1 >= len(ts) or ts[j][1] != '(':
                continue
            first = string_literal(ts[j + 1][1])
            if first is None:
                continue
            context = plural = None
            if name in {'trc', 'pgettext', 'trn', 'trnf'}:
                if j + 3 >= len(ts) or ts[j + 2][1] != ',':
                    continue
                second = string_literal(ts[j + 3][1])
                if second is None:
                    continue
                if name in {'trc', 'pgettext'}:
                    context, first = first, second
                else:
                    plural = second
            if first:
                messages[(context, first, plural)].add(
                    f'{path.relative_to(root)}:{source.count(chr(10), 0, offset) + 1}')
    return messages


def quote(text):
    return json.dumps(text, ensure_ascii=False)


def po_text(domain, messages, translations=None, plurals=None, locale=None, *, version):
    translations = translations or {}
    plurals = plurals or {}
    header = [
        f'Project-Id-Version: {domain} {version}\n',
        'MIME-Version: 1.0\n',
        'Content-Type: text/plain; charset=UTF-8\n',
        'Content-Transfer-Encoding: 8bit\n',
    ]
    if locale:
        header += [f'Language: {locale}\n', 'Plural-Forms: nplurals=2; plural=(n != 1);\n']
    lines = ['# Generated from English source messages.', 'msgid ""', 'msgstr ""']
    lines += [quote(line) for line in header]
    for (context, msgid, plural), refs in sorted(messages.items(), key=lambda item: (item[0][0] or '', item[0][1])):
        lines += ['', '#: ' + ' '.join(sorted(refs))]
        if context:
            lines += ['msgctxt ' + quote(context)]
        lines += ['msgid ' + quote(msgid)]
        if plural is None:
            value = translations.get((context, msgid), translations.get(msgid, ''))
            lines += ['msgstr ' + quote(value)]
        else:
            one, many = plurals.get((msgid, plural), ('', ''))
            lines += ['msgid_plural ' + quote(plural),
                      'msgstr[0] ' + quote(one), 'msgstr[1] ' + quote(many)]
    return '\n'.join(lines) + '\n'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument('--domain')
    args = parser.parse_args()
    root = args.root.resolve()
    # The Cargo package name: the folder may be named otherwise (a release archive)
    manifest = (root / "Cargo.toml").read_text()
    version = re.search(r'^version = "(.+)"', manifest, re.M).group(1)
    domain = args.domain or re.search(r'^name = "(.+)"', manifest, re.M).group(1)
    target = root / 'po' / f'{domain}.pot'
    target.parent.mkdir(exist_ok=True)
    target.write_text(po_text(domain, extract(root), version=version), encoding='utf-8')
    print(target)


if __name__ == '__main__':
    main()
