"""Exercise the runner preparation against synthetic apt files only."""

import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from prepare_apt import prepare

MS = "https://packages.microsoft.com/ubuntu/26.04/prod"
UBUNTU = "http://security.ubuntu.com/ubuntu"
HOSTED = {"GITHUB_ACTIONS": "true", "RUNNER_OS": "Linux", "RUNNER_ENVIRONMENT": "github-hosted"}


class SourceSelection(unittest.TestCase):
    @patch.dict(os.environ, HOSTED, clear=True)
    @patch("prepare_apt.subprocess.run")
    def test_dedicated_only(self, run):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            prepare(root)
            run.assert_not_called()
            for name, content in {
                "ms.list": f"# optional\ndeb [signed-by=/key arch=amd64] {MS} resolute main",
                "ms.sources": f"Types: deb\nURIs: {MS}/\nSuites: resolute\nSigned-By: /key",
                "mixed.list": f"deb {MS} resolute main\ndeb {UBUNTU} resolute-security main",
                "mixed.sources": f"URIs: {MS}\n\nURIs: {UBUNTU}",
                "two.sources": f"URIs: {MS} {UBUNTU}",
                "continued.sources": f"URIs: {MS}\n {UBUNTU}",
                "ubuntu.sources": f"URIs: {UBUNTU}",
                "similar.list": f"deb {MS.replace('.com', '.com.example')} resolute main",
                "other.list": "deb https://packages.microsoft.com/repos/code stable main",
                "comment.list": f"# deb {MS} resolute main",
            }.items():
                (root / name).write_text(content)

            def rename(args, *, check):
                self.assertTrue(check)
                self.assertEqual(args[:4], ["sudo", "mv", "-n", "--"])
                Path(args[4]).rename(args[5])

            run.side_effect = rename
            prepare(root)
            prepare(root)
            self.assertEqual(run.call_count, 2)
            self.assertEqual(sorted(p.name for p in root.glob("*.disabled")),
                             ["ms.list.disabled", "ms.sources.disabled"])

    @patch("prepare_apt.subprocess.run")
    def test_local_or_self_hosted_untouched(self, run):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "ms.list").write_text(f"deb {MS} resolute main")
            for env in [{}, dict(HOSTED, RUNNER_ENVIRONMENT="self-hosted"),
                        dict(HOSTED, RUNNER_OS="Windows")]:
                with patch.dict(os.environ, env, clear=True):
                    prepare(root)
            run.assert_not_called()
