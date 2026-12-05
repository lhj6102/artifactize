# Run as an argv program, before importing from the staged package. -I -S disables
# environment overrides and user site startup; only the installed runtime is on sys.path.
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
import sys
import zipfile

path, expected, libs, entry, *args = sys.argv[1:]
root = os.path.dirname(path)

def digest(data):
    return hashlib.sha256(data).hexdigest()

with open(path, 'rb') as stream:
    manifest = stream.read()
if digest(manifest) != expected:
    raise RuntimeError('ACP Python snapshot catalog changed')
catalog = dict(json.loads(manifest))

def relative_source(path):
    try:
        rel = os.path.relpath(path, root)
    except ValueError:
        return None  # Windows paths on different drives are never in the stage.
    if rel == '..' or rel.startswith('..' + os.sep) or os.path.isabs(rel):
        return None
    return rel.replace(os.sep, '/')

def checked(path):
    with open(path, 'rb') as stream:
        data = stream.read()
    if digest(data) != catalog.get(relative_source(path)):
        raise RuntimeError('ACP Python import changed since consent')
    return data

class Source(importlib.machinery.SourceFileLoader):
    def get_code(self, fullname):
        return compile(checked(self.path), self.path, 'exec', dont_inherit=True)

class StagedImports:
    def find_spec(self, name, path=None, target=None):
        spec = importlib.machinery.PathFinder.find_spec(name, path, target)
        if spec is None or spec.origin is None or relative_source(spec.origin) is None:
            return spec
        if not isinstance(spec.loader, importlib.machinery.SourceFileLoader):
            raise ImportError('Cannot verify this non-source staged Python import')
        spec.loader = Source(name, spec.origin)
        return spec

class ArchiveImports:
    def __init__(self, archive):
        self.archive = archive

    def find_spec(self, name, path=None, target=None):
        stem = name.replace('.', '/')
        for member, package in [(stem + '/__init__.py', True), (stem + '.py', False)]:
            try:
                source = self.archive.read(member)
            except KeyError:
                continue
            loader = ArchiveSource(entry + '/' + member, source)
            return importlib.util.spec_from_loader(name, loader, is_package=package)
        return None

class ArchiveSource:
    def __init__(self, filename, source):
        self.filename = filename
        self.source = source

    def create_module(self, spec):
        return None

    def exec_module(self, module):
        module.__file__ = self.filename
        exec(compile(self.source, self.filename, 'exec', dont_inherit=True), vars(module))

sys.meta_path = [StagedImports() if finder is importlib.machinery.PathFinder else finder
                 for finder in sys.meta_path]
sys.path[:0] = [os.path.dirname(entry), *filter(None, libs.split(os.pathsep))]
sys.argv[:] = [entry, *args]
source = checked(entry)
if zipfile.is_zipfile(io.BytesIO(source)):
    archive = zipfile.ZipFile(io.BytesIO(source))
    sys.meta_path.insert(0, ArchiveImports(archive))
    source = archive.read('__main__.py')
main = sys.modules['__main__']
main.__file__ = entry
exec(compile(source, entry, 'exec', dont_inherit=True), vars(main))
