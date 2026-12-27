#!/usr/bin/env python3
"""check_upstream.py passes the licences the vendored codecs carry and refuses
the ones that cannot be combined with GPL-3.0-or-later.

SPDX-License-Identifier: GPL-3.0-or-later
"""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_upstream  # noqa: E402

PIN = """name: libwma (Rockbox)
url: https://github.com/Rockbox/rockbox.git
commit: cb8d42cf9ca222472bcf464a662899bf5f4eb12b
sha256: 1492ab3def1e3940e810e3ff438bae869d1cee8a8a238b13144684434ccf68eb
licence: {licence}
licence_file: COPYING.LIB
"""


def problems(licence):
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / "UPSTREAM"
        path.write_text(PIN.format(licence=licence))
        return check_upstream.check(path)


class Licences(unittest.TestCase):
    def test_lgpl_2_0_or_later_passes(self):
        self.assertEqual(problems("LGPL-2.0-or-later"), [])

    def test_every_part_of_a_conjunction_must_pass(self):
        self.assertEqual(problems("LGPL-2.0-or-later AND LGPL-2.1-or-later AND GPL-2.0-or-later AND BSD-3-Clause"),
                         [])
        self.assertEqual(problems("LGPL-2.0-or-later AND GPL-2.0-only"),
                         ["GPL-2.0-only code cannot be combined with GPL-3.0"])

    def test_only_versions_are_refused(self):
        self.assertEqual(problems("LGPL-2.0-only"), ["LGPL-2.0-only code cannot be combined with GPL-3.0"])
        self.assertEqual(problems("GPL-2.0-only"), ["GPL-2.0-only code cannot be combined with GPL-3.0"])

    def test_unknown_licence_is_refused(self):
        self.assertEqual(problems("LicenseRef-Proprietary"),
                         ["LicenseRef-Proprietary is not on the GPL-3.0-compatible list"])

    def test_one_compatible_alternative_is_enough(self):
        self.assertEqual(problems("GPL-2.0-only OR LGPL-2.0-or-later"), [])


if __name__ == "__main__":
    unittest.main()
