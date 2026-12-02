#!/usr/bin/env python3
"""Write SSM installation parameters without transmitting them or invoking AWS."""

import argparse
import base64
import json
from pathlib import Path
import re
import shlex


class InstallCommand:
    @staticmethod
    def main():
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--config", required=True, type=Path)
        parser.add_argument("--volume", required=True)
        parser.add_argument("--image", required=True, help="Immutable ECR image digest URI")
        parser.add_argument("--log-group", required=True)
        parser.add_argument("--initialize-new-state", action="store_true")
        parser.add_argument("--output", type=Path, required=True)
        args = parser.parse_args()
        config = json.loads(args.config.read_text())
        if not re.fullmatch(r"[a-z][a-z0-9-]{1,62}", config["service_name"]):
            raise SystemExit("Invalid service_name")
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*", config["env_prefix"]):
            raise SystemExit("Invalid env_prefix")
        script = Path(__file__).with_name("install-host.sh").read_bytes()
        encoded = base64.b64encode(script).decode("ascii")
        arguments = [args.volume, args.image, config["region"], args.log_group]
        if args.initialize_new_state:
            arguments.append("--initialize-new-state")
        target = f"/tmp/{config['service_name']}-install-host.sh"
        payload = {"commands": [
            "set -euo pipefail", "umask 077",
            "export MODERATION_SERVICE=" + shlex.quote(config["service_name"]),
            "export MODERATION_PREFIX=" + shlex.quote(config["env_prefix"]),
            "export MODERATION_SENDER=" + shlex.quote(config["sender"]),
            "printf '%s' " + shlex.quote(encoded) + " | base64 --decode > " + shlex.quote(target),
            "bash " + shlex.quote(target) + " " + shlex.join(arguments),
        ], "executionTimeout": ["900"]}
        with args.output.open("x") as output:
            json.dump(payload, output, indent=2)
            output.write("\n")
        print(f"Wrote {args.output}; no AWS calls made.")


if __name__ == "__main__":
    InstallCommand.main()
