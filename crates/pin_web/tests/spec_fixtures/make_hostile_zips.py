"""#177 KP-083 Independent Tester (REQ-WEB-007, SPEC 3.5, R11): writes a small
hostile-zip set with Python's own zipfile writer (independent of the Rust
writer in support.rs), for spec_web_loader.rs.

usage: python3 -I make_hostile_zips.py <out_dir> <valid_bundle_dir>

Writes <out_dir>/<case>.zip. Cases named ok_* must load; every other case
must be refused with the native text. Generated data stays small: the bomb
entries are highly compressible zeros.
"""

import os
import sys
import zipfile


def write(path, entries, compression=zipfile.ZIP_DEFLATED):
    with zipfile.ZipFile(path, "w", compression=compression) as z:
        for info, data in entries:
            z.writestr(info, data)


def info(name, mode=None, system=3):
    i = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
    i.create_system = system
    i.compress_type = zipfile.ZIP_DEFLATED
    if mode is not None:
        i.external_attr = mode << 16
    return i


def main():
    out, bundle = sys.argv[1], sys.argv[2]
    os.makedirs(out, exist_ok=True)
    toml = b'schema_version = 1\n'
    p = lambda n: os.path.join(out, n)
    write(p("py_dotdot.zip"), [(info("table.toml"), toml), (info("../escape.txt"), b"x")])
    write(p("py_dotdot_inner.zip"), [(info("a/../../escape.txt"), b"x")])
    write(p("py_absolute.zip"), [(info("/etc/escape.txt"), b"x")])
    write(p("py_symlink.zip"), [(info("table.toml"), toml),
                                (info("link", mode=0o120777), b"../../etc/passwd")])
    write(p("py_ratio_bomb.zip"), [(info("bomb.bin"), b"\0" * (2 << 20))])
    write(p("py_many_entries.zip"),
          [(info("e/%05d" % i), b"") for i in range(10001)],
          compression=zipfile.ZIP_STORED)
    import warnings
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        write(p("py_duplicate.zip"), [(info("table.toml"), toml), (info("table.toml"), toml)])
    write(p("py_no_root_marker.zip"), [(info("readme.txt"), b"no table here")])
    with open(p("py_empty.zip"), "wb"):
        pass
    with open(p("py_not_a_zip.zip"), "wb") as f:
        f.write(b"PK\x03\x04" + bytes(range(256)) * 4)
    # A valid bundle, deflated by Python: must load.
    entries = []
    for root, _dirs, files in sorted(os.walk(bundle)):
        for name in sorted(files):
            full = os.path.join(root, name)
            rel = os.path.relpath(full, bundle).replace(os.sep, "/")
            with open(full, "rb") as f:
                entries.append((info(rel, mode=0o100644), f.read()))
    write(p("ok_bundle_deflated.zip"), entries)
    # The same bundle inside one wrapper folder: must load too.
    wrapped = []
    for i, data in entries:
        wrapped.append((info("wrapper/" + i.filename, mode=0o100644), data))
    write(p("ok_bundle_wrapped.zip"), wrapped)


if __name__ == "__main__":
    main()
