"""Compare a translated Markdown document with its source and glossary.

check.py structure SOURCE TRANSLATION            the headings, code and links are the same
check.py glossary SOURCE GLOSSARY                every term is in the source, translated one way
check.py terms SOURCE GLOSSARY TRANSLATION       every term is translated as the glossary says

Prints what differs and exits 1, or exits 0.
"""

import re
import sys


def read(path):
    with open(path, encoding="utf-8") as file:
        return file.read()


def split(text):
    """The prose of a document, and its fenced code blocks."""
    prose, blocks, fence = [], [], None
    for line in text.splitlines():
        opening = re.match(r"```+|~~~+", line)
        if fence is None and opening:
            fence = opening.group()
            blocks.append([line])
        elif fence is not None:
            blocks[-1].append(line)
            if line.strip() == fence:
                fence = None
        else:
            prose.append(line)
    return "\n".join(prose), ["\n".join(block) for block in blocks]


def terms(path):
    """The `original = translation` lines of a glossary; `#` starts a comment."""
    for number, line in enumerate(read(path).splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        original, _, translation = (part.strip() for part in line.partition("="))
        if not (original and translation):
            sys.exit(f"Line {number} of the glossary is not `original = translation`: {line}")
        yield original, translation


def structure(source, translation):
    (source, source_code), (translation, code) = split(read(source)), split(read(translation))
    if source_code != code:
        yield f"The code blocks differ: {source_code} became {code}."
    for name, pattern in [
        ("heading levels", r"(?m)^(#{1,6}) "),
        ("inline code", r"`([^`]+)`"),
        ("link targets", r"\]\(([^)\s]+)"),
    ]:
        expected, actual = re.findall(pattern, source), re.findall(pattern, translation)
        if name != "heading levels":
            expected, actual = sorted(expected), sorted(actual)
        if expected != actual:
            yield f"The {name} differ: {expected} became {actual}."


def glossary(source, path):
    prose = split(read(source))[0].lower()
    seen = {}
    for original, translation in terms(path):
        if original.lower() not in prose:
            yield f"`{original}` is not in the source."
        if seen.setdefault(original.lower(), translation) != translation:
            yield f"`{original}` is translated as {seen[original.lower()]} and as {translation}."
    if not seen:
        yield "The glossary has no terms."


def uses_terms(source, path, translation):
    source, translation = (split(read(name))[0].lower() for name in (source, translation))
    for original, word in terms(path):
        if original.lower() in source and word.lower() not in translation:
            yield f"The translation of `{original}`, {word}, is not used."


checks = {"structure": structure, "glossary": glossary, "terms": uses_terms}
found = list(checks[sys.argv[1]](*sys.argv[2:]))
print("\n".join(found))
sys.exit(bool(found))
