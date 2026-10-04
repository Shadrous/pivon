#!/usr/bin/env python3
"""Piertanova-managed SearXNG entry point for the relocated Windows runtime."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path


def main() -> int:
    parser = argparse.ArgumentParser(description="Run Piertanova's local SearXNG service")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8888)
    parser.add_argument("--threads", type=int, default=6)
    args = parser.parse_args()

    settings_path = os.environ.get("SEARXNG_SETTINGS_PATH")
    if not settings_path or not Path(settings_path).is_file():
        parser.error("SEARXNG_SETTINGS_PATH must point to Piertanova's generated per-user settings.yml")
    ready_token = os.environ.get("PIERTANOVA_SEARXNG_READY_TOKEN")
    if not ready_token:
        parser.error("PIERTANOVA_SEARXNG_READY_TOKEN must be supplied by the process supervisor")
    if not 1 <= args.port <= 65535 or args.threads < 1:
        parser.error("port must be 1..65535 and threads must be positive")

    app_root = Path(__file__).resolve().parent
    os.chdir(app_root)
    # The package inventory is immutable after assembly; keep runtime imports
    # from creating __pycache__ entries inside the installed app directory.
    sys.dont_write_bytecode = True
    sys.path.insert(0, str(app_root))

    from searx import webapp  # noqa: F401
    from searx.webapp import app
    import waitress

    # create_server binds the socket before the owner receives the readiness marker.
    server = waitress.create_server(
        app,
        host=args.host,
        port=args.port,
        threads=args.threads,
        expose_tracebacks=False,
        clear_untrusted_proxy_headers=True,
    )
    print(f"PIERTANOVA_SEARXNG_READY:{ready_token}", flush=True)
    server.run()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
