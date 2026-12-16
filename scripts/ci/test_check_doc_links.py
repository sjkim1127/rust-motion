import os
import subprocess
import tempfile
import unittest

import check_doc_links as cdl


class AnchorTests(unittest.TestCase):
    def test_github_slugs(self):
        text = "# CI\n## Test oracle\n### 3.1 `native` — The Reference\n## Test oracle\n"
        self.assertEqual(
            cdl.anchors(text),
            {"ci", "test-oracle", "31-native--the-reference", "test-oracle-1"},
        )

    def test_headings_in_code_blocks_are_not_anchors(self):
        self.assertEqual(cdl.anchors("```\n# not a heading\n```\n# Real\n"), {"real"})


class BrokenLinkTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = self.dir.name
        subprocess.run(["git", "init", "-q", self.root], check=True)
        self.write("docs/guide.md", "# Guide\n## Install steps\n")

    def tearDown(self):
        self.dir.cleanup()

    def write(self, rel, text):
        path = os.path.join(self.root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(text)
        subprocess.run(["git", "-C", self.root, "add", rel], check=True)

    def problems(self):
        return cdl.broken_links(self.root, cdl.tracked_markdown(self.root))

    def test_valid_links_pass(self):
        self.write("README.md", "[g](docs/guide.md) [i](docs/guide.md#install-steps) "
                                "[d](docs/) <a href=\"docs/guide.md\">x</a> [u](https://x.y/z) "
                                "[self](#top)\n# Top\n")
        self.assertEqual(self.problems(), [])

    def test_missing_file_and_heading_are_reported(self):
        self.write("README.md", "[a](docs/moved.md) [b](docs/guide.md#nope) "
                                "<img src=\"docs/logo.png\">\n")
        self.assertEqual(self.problems(), [
            "README.md: docs/moved.md: no such file",
            "README.md: docs/guide.md#nope: no such heading",
            "README.md: docs/logo.png: no such file",
        ])

    def test_links_in_code_are_ignored(self):
        self.write("README.md", "`[a](missing.md)`\n```\n[b](missing.md)\n```\n")
        self.assertEqual(self.problems(), [])

    def test_relative_to_the_linking_file(self):
        self.write("docs/sub/page.md", "[up](../guide.md) [wrong](guide.md)\n")
        self.assertEqual(self.problems(), ["docs/sub/page.md: guide.md: no such file"])


if __name__ == "__main__":
    unittest.main()
