import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("conversion", Path(__file__).with_name("prepare-dev-conversion.py"))
conversion = importlib.util.module_from_spec(spec)
spec.loader.exec_module(conversion)


class ConversionTests(unittest.TestCase):
    def test_drop_dispatch_unmanaged_verifies_exact_predecessor_and_embedded_plan(self):
        old = dict(application_id=1, format=1, baseline="base", definition="old", catalog="before", result="before")
        new = dict(old, definition="new", catalog="after", result="after", with_dispatch_unmanaged="before")
        plan = dict(source="old", target="new", catalog="before", alter=[], drop_dispatch_unmanaged=True)
        with patch.object(conversion, "preview", side_effect=[old, new]) as preview:
            self.assertEqual(conversion.prepare("old", "new", [], drop_dispatch_unmanaged=True), plan)
            self.assertEqual(preview.call_args.args, ("new", ["drop-dispatch-unmanaged"]))
        with patch.object(conversion, "preview", side_effect=[old, dict(new, embedded=plan)]):
            result = conversion.prepare("old", "new", [], verify=True, drop_dispatch_unmanaged=True)
            self.assertEqual(result, dict(verified=True, definition="new", conversion=True))
        for invalid in [dict(new, with_dispatch_unmanaged="wrong"), dict(new, result="wrong"),
                        dict(new, baseline="other"), dict(new, embedded=None),
                        dict(new, embedded=dict(plan, merge_dispatch=True))]:
            with self.subTest(candidate=invalid), patch.object(conversion, "preview", side_effect=[old, invalid]):
                with self.assertRaises(ValueError):
                    conversion.prepare("old", "new", [], verify=True, drop_dispatch_unmanaged=True)

    def test_drop_dispatch_unmanaged_rejects_mixed_changes_before_preview(self):
        for args in [dict(alter=["settings ADD COLUMN extra TEXT"]), dict(alter=[], add_table="ideas"),
                     dict(alter=[], merge_dispatch=True)]:
            with self.subTest(args=args), patch.object(conversion, "preview") as preview:
                with self.assertRaises(ValueError):
                    conversion.prepare("old", "new", drop_dispatch_unmanaged=True, **args)
                preview.assert_not_called()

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
