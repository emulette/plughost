#!/usr/bin/env python3
"""Build and run a clean application, helper, and plughost command against cargo package artifacts."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile


def run(arguments: list[str], directory: Path) -> None:
    subprocess.run(arguments, cwd=directory, check=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    output = root / "target" / "package-consumer"
    if output.exists():
        shutil.rmtree(output)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"], cwd=root
    ))
    libraries = [
        "plughost-thread", "plughost-core", "plughost-device", "plughost-formats",
        "plughost-helper", "plughost", "plughost-capture", "plughost-for-asio",
        "plughost-remote-sender",
    ]
    names = libraries + ["plughost-cli"]
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "plughost")
    # The consumer below builds every crate from these archives. Cargo's own verification would
    # reuse sources it extracted earlier for the same unreleased version.
    package = ["cargo", "package", "--locked", "--no-verify", "--target-dir", str(output / "packages")]
    if args.allow_dirty:
        package.append("--allow-dirty")
    for name in names:
        package += ["-p", name]
    run(package, root)

    consumer = output / "consumer"
    consumer.mkdir(parents=True)
    for name in names:
        archive = output / "packages" / "package" / f"{name}-{version}.crate"
        with tarfile.open(archive) as contents:
            # Archives were created above by cargo from this checkout.
            contents.extractall(consumer / "crates")
    patches = "\n".join(
        f'{name} = {{ path = "crates/{name}-{version}" }}' for name in libraries
    )
    # The packaged command is a member as it was published, its dependencies patched in.
    (consumer / "Cargo.toml").write_text(
        f'[workspace]\nmembers = ["app", "helper", "crates/plughost-cli-{version}"]\nresolver = "3"\n'
        f"[patch.crates-io]\n{patches}\n", encoding="utf-8"
    )
    # The application also builds plughost-capture and plughost-remote-sender, which are empty off
    # macOS.
    members = [
        ("app", ["plughost", "plughost-capture", "plughost-remote-sender"]),
        ("helper", ["plughost-helper"]),
    ]
    for name, dependencies in members:
        member = consumer / name
        (member / "src").mkdir(parents=True)
        requirements = "".join(f'{dependency} = "={version}"\n' for dependency in dependencies)
        (member / "Cargo.toml").write_text(
            f'[package]\nname = "package-{name}"\nversion = "0.0.0"\nedition = "2024"\n'
            f'[dependencies]\n{requirements}', encoding="utf-8"
        )
    shutil.copyfile(root / "release-tests/package-consumer/app.rs", consumer / "app/src/main.rs")
    (consumer / "helper/src/main.rs").write_text(
        "fn main() -> std::process::ExitCode { plughost_helper::run() }\n", encoding="utf-8"
    )
    # Start from the repository's lockfile so the consumer builds the dependency versions CI
    # tested. Cargo adds only the consumer's own packages.
    shutil.copyfile(root / "Cargo.lock", consumer / "Cargo.lock")
    # With every feature, as only the command's `asio` takes in plughost-for-asio. Nothing below
    # builds that crate, whose build fetches an SDK.
    resolved = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--all-features", "--format-version", "1"], cwd=consumer
    ))
    for name in names:
        package = next(p for p in resolved["packages"] if p["name"] == name)
        assert package["source"] is None
        assert Path(package["manifest_path"]).resolve().is_relative_to(consumer / "crates")
    # Kept between runs, so the registry dependencies compile once.
    # Extracted files carry the archives' fixed timestamps, which would let Cargo reuse the build
    # of earlier sources, so the packaged crates are always compiled again.
    build = root / "target" / "package-consumer-build"
    clean = ["cargo", "clean", "--release", "--locked", "--target-dir", str(build)]
    for name in names:
        clean += ["-p", name]
    run(clean, consumer)
    run(["cargo", "build", "--workspace", "--release", "--locked", "--target-dir", str(build)], consumer)
    suffix = ".exe" if os.name == "nt" else ""
    helper = build / "release" / f"package-helper{suffix}"
    if sys.platform == "darwin":
        app = output / "PackageHelper.app"
        run([str(root / "scripts/macos/package-app.sh"), str(helper), str(app),
             "com.studio.plughost.package-consumer"], root)
        helper = app / "Contents/MacOS/package-helper"
    run([str(build / "release" / f"package-app{suffix}"), str(helper),
         str(root / "target/test-plugins"), str(consumer / "scan.json")], consumer)
    # The packaged command is its own helper, which a scan starts.
    command = str(build / "release" / f"plughost{suffix}")
    run([command, "scan", "--folder", str(root / "target/test-plugins"),
         "--cache", str(consumer / "command-scan.json")], consumer)


if __name__ == "__main__":
    main()
