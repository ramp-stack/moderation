#!/usr/bin/env python3
"""Package allowlisted moderation build inputs using an app's deployment configuration."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import zipfile


class SourcePackage:
    @staticmethod
    def main():
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--config", required=True, type=Path)
        parser.add_argument("--app-config", required=True, type=Path,
                            help="JSON exported from the app's ModerationConfig")
        parser.add_argument("output", type=Path, help="New ZIP outside the source workspace")
        args = parser.parse_args()
        config = json.loads(args.config.read_text())
        app_config = json.loads(args.app_config.read_text())
        if not all(field in app_config for field in ["id", "app_name", "authority", "recipient"]):
            raise SystemExit("Use the JSON exported from App::moderation()")
        app_config = {field: app_config[field] for field in ["id", "app_name", "authority", "recipient"]}
        for field, pattern in [("binary", r"[a-z][a-z0-9_-]{1,62}"), ("service_name", r"[a-z][a-z0-9-]{1,62}")]:
            if not re.fullmatch(pattern, config[field]):
                raise SystemExit(f"Invalid {field}")
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*", config["env_prefix"]):
            raise SystemExit("Invalid env_prefix")
        bootstrap = Path(config["buildspec_path"])
        if bootstrap.is_absolute() or ".." in bootstrap.parts or bootstrap.suffix not in [".yml", ".yaml"]:
            raise SystemExit("buildspec_path must stay inside the source archive")
        shared = Path(__file__).resolve().parents[1]
        workspace = shared.parent
        entries = [
            (shared / "Cargo.toml", Path("moderation/Cargo.toml")),
            (shared / "Cargo.lock", Path("moderation/Cargo.lock")),
            (shared / "build.rs", Path("moderation/build.rs")),
            (shared / "moderation/model.onnx", Path("moderation/moderation/model.onnx")),
            (shared / "moderation/model-NOTICE.txt", Path("moderation/moderation/model-NOTICE.txt")),
            (shared / "deploy/Dockerfile", Path("moderation/deploy/Dockerfile")),
            (shared / "deploy/Dockerfile.dockerignore", Path("moderation/deploy/Dockerfile.dockerignore")),
            (shared / "deploy/buildspec.yml", bootstrap),
        ]
        entries.extend((path, Path("moderation") / path.relative_to(shared))
                       for path in sorted((shared / "src").rglob("*.rs")))
        for path, _ in entries:
            if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(workspace):
                raise SystemExit(f"Refusing missing, linked, or out-of-tree input: {path}")
        if len({str(destination) for _, destination in entries}) != len(entries):
            raise SystemExit("Buildspec path collides with another archive entry")
        output = args.output.resolve()
        if output.is_relative_to(workspace):
            raise SystemExit("Place the archive outside the source workspace")
        with zipfile.ZipFile(output, "x", compression=zipfile.ZIP_DEFLATED) as archive:
            for path, destination in entries:
                archive.write(path, destination)
            archive.writestr("app-moderation.json", json.dumps(app_config))
            archive.writestr("deployment.json", json.dumps({field: config[field]
                for field in ["binary", "service_name", "env_prefix"]}))
        print(f"Created {output}: {len(entries) + 2} allowlisted files, {output.stat().st_size} bytes")
        print(f"SHA256={hashlib.sha256(output.read_bytes()).hexdigest()}")


if __name__ == "__main__":
    SourcePackage.main()
