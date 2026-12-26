import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("conversion", Path(__file__).with_name("prepare-dev-conversion.py"))
conversion = importlib.util.module_from_spec(spec)
spec.loader.exec_module(conversion)


class ConversionTests(unittest.TestCase):
    def test_merge_plan_and_candidate_verification(self):
        old = dict(application_id=1, format=1, baseline="base", definition="old", catalog="before", result="before")
        new = dict(old, definition="new", catalog="after", result="after", before_merge="before")
        plan = dict(source="old", target="new", catalog="before", alter=[], merge_dispatch=True)
        with patch.object(conversion, "preview", side_effect=[old, new]) as preview:
            self.assertEqual(conversion.prepare("old", "new", [], merge_dispatch=True), plan)
            self.assertEqual(preview.call_args.args, ("new", ["merge-dispatch"]))
        with patch.object(conversion, "preview", side_effect=[old, dict(new, embedded=plan)]):
            self.assertTrue(conversion.prepare("old", "new", [], verify=True, merge_dispatch=True)["verified"])
        for invalid in [dict(new, before_merge="wrong"), dict(new, result="wrong"), dict(new, format=2)]:
            with patch.object(conversion, "preview", side_effect=[old, invalid]):
                with self.assertRaises(ValueError):
                    conversion.prepare("old", "new", [], merge_dispatch=True)

    def test_merge_cannot_mix_changes(self):
        for alter, table in [(["settings ADD COLUMN extra TEXT"], None), ([], "ideas")]:
            with patch.object(conversion, "preview") as preview:
                with self.assertRaises(ValueError):
                    conversion.prepare("old", "new", alter, add_table=table, merge_dispatch=True)
                preview.assert_not_called()


if __name__ == "__main__":
    unittest.main()
