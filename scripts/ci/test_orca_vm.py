"""Regression tests for scripts/orca-vm/, with the cloud and SSH stubbed out."""

import os
import shutil
import subprocess
import tempfile
import unittest

ORCA_VM = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "orca-vm")
# macOS ships bash 3.2 at /bin/bash, the oldest shell these scripts must run on.
BASH = "/bin/bash" if os.path.exists("/bin/bash") else shutil.which("bash")


@unittest.skipUnless(BASH and shutil.which("jq") and shutil.which("git"), "needs bash, jq and git")
class OrcaVmTests(unittest.TestCase):
    def run_bash(self, script, **env):
        # An empty HOME keeps this machine's settings and Git configuration out.
        with tempfile.TemporaryDirectory() as home:
            result = subprocess.run(
                [BASH, "-c", 'set -euo pipefail\n. "$ORCA_VM/common.sh"\n' + script],
                env={
                    "PATH": os.environ["PATH"],
                    "HOME": home,
                    "ORCA_VM": ORCA_VM,
                    "GIT_CONFIG_NOSYSTEM": "1",
                    **env,
                },
                cwd=home,
                capture_output=True,
                text=True,
                timeout=60,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def test_vultr_connect_waits_until_the_restore_is_over(self):
        # The states a new instance went through while its snapshot was restored.
        # "active" and "running" come first, well before the server is up.
        out = self.run_bash(
            r"""
            . "$ORCA_VM/providers/vultr.sh"
            HOSTKEY_DIR=$HOME
            echo "ssh-ed25519 AAAA" >"$HOSTKEY_DIR/orca-rust-motion-test.pub"
            echo 0 >"$HOME/reads"
            vultr() {
              case "$2" in
                "/instances?"*)
                  echo '{"instances":[{"id":"i","label":"orca-rust-motion-test","tags":["orca-rust-motion"]}]}'
                  ;;
                *)
                  local n power server
                  n=$(($(cat "$HOME/reads") + 1))
                  echo "$n" >"$HOME/reads"
                  case "$n" in
                    1) power=running server=installingbooting ;;
                    2) power=stopped server=locked ;;
                    *) power=running server=ok ;;
                  esac
                  echo "$server" >"$HOME/server_status"
                  printf '{"instance":{"status":"active","power_status":"%s","server_status":"%s","main_ip":"192.0.2.1"}}\n' \
                    "$power" "$server"
                  ;;
              esac
            }
            sleep() { :; }
            allow_ssh() { :; }
            trust_host() { :; }
            remote_ssh() { :; }
            wait_for_ssh() { echo "ssh wait began at server_status=$(cat "$HOME/server_status")"; }
            p_connect orca-rust-motion-test
            """
        )
        self.assertEqual(out.strip(), "ssh wait began at server_status=ok")

    def test_environment_gets_the_identity_a_local_commit_would_use(self):
        # No user.name is configured, but Git can still name an author. The
        # environment cannot work that out itself, so it must be sent along.
        out = self.run_bash(
            r"""
            remote_ssh() { printf '%s\n' "$3"; }
            sync_repo 192.0.2.1 22
            """,
            GIT_AUTHOR_NAME="Test Author",
            GIT_AUTHOR_EMAIL="author@example.com",
        )
        self.assertIn("name=Test\\ Author email=author@example.com", out)


if __name__ == "__main__":
    unittest.main()
