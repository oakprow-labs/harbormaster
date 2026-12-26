import copy
import io
import unittest
import urllib.error

import first_publish as fp

ENVIRONMENT = {
    "name": "crates-io-first-publish",
    "protection_rules": [
        {"type": "branch_policy"},
        {"type": "required_reviewers", "reviewers": [{"type": "User", "reviewer": {"login": "gpullela"}}]},
    ],
    "deployment_branch_policy": {"protected_branches": False, "custom_branch_policies": True},
}
POLICIES = {"total_count": 1, "branch_policies": [{"name": "main", "type": "branch"}]}


class Name(unittest.TestCase):
    def test_accepts_crate_names(self):
        for name in ("a", "harbormaster-client", "a_b2", "a" * 64):
            fp.check_name(name)

    def test_refuses_everything_else(self):
        for name in ("", "a" * 65, "-p", "1a", "A", "a b", "a;b", "a/b", "a.b", "a?b", "a*", "a\n", "a\nb", "é"):
            with self.subTest(name=name), self.assertRaises(fp.Refused):
                fp.check_name(name)


class Member(unittest.TestCase):
    def metadata(self, publish):
        return {
            "workspace_members": ["id-a"],
            "packages": [{"id": "id-a", "name": "new-crate", "publish": publish}, {"id": "id-b", "name": "outside", "publish": None}],
        }

    def test_unrestricted_or_crates_io_may_be_published(self):
        fp.check_member("new-crate", self.metadata(None))
        fp.check_member("new-crate", self.metadata(["other", "crates-io"]))

    def test_publish_false_or_another_registry_is_refused(self):
        for publish in ([], ["other"]):
            with self.subTest(publish=publish), self.assertRaises(fp.Refused):
                fp.check_member("new-crate", self.metadata(publish))

    def test_the_name_must_be_a_member_exactly(self):
        for name in ("new_crate", "new", "outside"):
            with self.subTest(name=name), self.assertRaises(fp.Refused):
                fp.check_member(name, self.metadata(None))


class Absent(unittest.TestCase):
    def opener(self, outcome):
        def open_url(request, timeout):
            self.request = request
            if isinstance(outcome, int):
                if outcome < 300:
                    response = io.BytesIO()
                    response.status = outcome
                    return response
                raise urllib.error.HTTPError(request.full_url, outcome, "x", {}, None)
            raise outcome

        return open_url

    def test_only_404_means_absent(self):
        fp.check_absent("new-crate", self.opener(404))
        self.assertEqual(self.request.full_url, "https://crates.io/api/v1/crates/new-crate")
        self.assertTrue(self.request.get_header("User-agent").startswith("first-publish"))

    def test_any_other_answer_is_refused(self):
        for outcome in (200, 204, 301, 302, 403, 410, 429, 500, 503, urllib.error.URLError("no network"), TimeoutError()):
            with self.subTest(outcome=outcome), self.assertRaises(fp.Refused):
                fp.check_absent("new-crate", self.opener(outcome))

    def test_redirects_are_not_followed(self):
        self.assertIsNone(fp.NoRedirect().redirect_request(None, None, 302, "x", {}, "https://example.com"))

    def test_a_bad_name_never_reaches_the_network(self):
        with self.assertRaises(fp.Refused):
            fp.check_absent("a/../b", self.opener(AssertionError("asked")))


class Environment(unittest.TestCase):
    def refused(self, change_environment=None, change_policies=None):
        environment, policies = copy.deepcopy(ENVIRONMENT), copy.deepcopy(POLICIES)
        if change_environment:
            change_environment(environment)
        if change_policies:
            change_policies(policies)
        with self.assertRaises(fp.Refused):
            fp.check_environment(environment, policies)

    def test_owner_reviewed_and_main_only_passes(self):
        fp.check_environment(ENVIRONMENT, POLICIES)

    def test_an_environment_with_no_rules_is_refused(self):
        with self.assertRaises(fp.Refused):
            fp.check_environment({"protection_rules": [], "deployment_branch_policy": None}, {})

    def test_reviewers_must_be_the_owner_and_nobody_else(self):
        other = {"type": "User", "reviewer": {"login": "someone"}}
        team = {"type": "Team", "reviewer": {"slug": "gpullela"}}
        self.refused(lambda e: e["protection_rules"].pop())
        for reviewers in ([], [other], [team], ENVIRONMENT["protection_rules"][1]["reviewers"] + [other]):
            with self.subTest(reviewers=reviewers):
                self.refused(lambda e: e["protection_rules"][1].update(reviewers=reviewers))

    def test_the_branch_rule_must_be_main_alone(self):
        self.refused(lambda e: e.update(deployment_branch_policy=None))
        self.refused(lambda e: e["deployment_branch_policy"].update(protected_branches=True))
        self.refused(lambda e: e["deployment_branch_policy"].update(custom_branch_policies=False))
        for policies in (
            [],
            [{"name": "v*", "type": "tag"}],
            [{"name": "main", "type": "tag"}],
            [{"name": "*", "type": "branch"}],
            [{"name": "main", "type": "branch"}, {"name": "dev", "type": "branch"}],
        ):
            with self.subTest(policies=policies):
                self.refused(change_policies=lambda p: p.update(branch_policies=policies, total_count=len(policies)))
        self.refused(change_policies=lambda p: p.update(total_count=2))


if __name__ == "__main__":
    unittest.main()
