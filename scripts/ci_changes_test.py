"""Exercise CI selection against real Git history; no API or runner is mocked."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest


SCRIPT = Path(__file__).with_name("ci_changes.py")
FULL = dict(agent_rust=True, rust_scope="workspace", frontend=True, bundle=True, helpers=True)
DOCS = dict(agent_rust=False, rust_scope="none", frontend=False, bundle=False, helpers=False)
AGENT = dict(DOCS, agent_rust=True, rust_scope="agent")
APP = dict(DOCS, rust_scope="workspace", frontend=True, bundle=True)


class SelectionTests(unittest.TestCase):
    def setUp(self):
        scratch = SCRIPT.resolve().parents[1] / "tmp"
        scratch.mkdir(exist_ok=True)
        self.temp = tempfile.TemporaryDirectory(prefix="solador-ci-", dir=scratch)
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        # Scratch repositories must not inherit workstation identity/hooks.
        self.env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        self.git("init", "-q")
        self.git("config", "user.name", "CI tests")
        self.git("config", "user.email", "ci@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.write("Cargo.toml", '[workspace.dependencies]\nshared = { path = "crates/shared" }\n')
        self.write("agent/Cargo.toml", '[dependencies]\nshared.workspace = true\n')
        self.write("crates/shared/Cargo.toml", '[build-dependencies]\nindirect = { path = "../indirect" }\n')
        self.write("crates/indirect/Cargo.toml", '[package]\nname = "indirect"\n')
        self.write("crates/app-only/Cargo.toml", '[package]\nname = "app-only"\n')
        self.write("agent/src/main.rs", "fn main() {}\n")
        self.write("app/ui/app.js", "// baseline\n")
        self.write("README.md", "baseline\n")
        self.base = self.commit()

    def git(self, *args):
        return subprocess.check_output(["git", "-C", str(self.repo), *args], text=True, env=self.env).strip()

    def write(self, path, value="changed\n"):
        dest = self.repo / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(value)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "fixture", "--allow-empty")
        return self.git("rev-parse", "HEAD")

    def run_selection(self, event="push", payload=None, force_full=None):
        if payload is None:
            payload = {"before": self.base, "after": self.git("rev-parse", "HEAD")}
        event_file = self.root / "event.json"
        event_file.write_text(json.dumps(payload))
        output = self.root / "outputs"
        output.unlink(missing_ok=True)
        env = dict(self.env, GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(self.root / "summary"))
        if force_full is not None:
            env["CI_FORCE_FULL"] = force_full
        result = subprocess.run(
            [sys.executable, str(SCRIPT), "--repo", str(self.repo),
             "--event-name", event, "--event-path", str(event_file)],
            env=env, text=True, capture_output=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        selection = json.loads(result.stdout)["selection"]
        expected_outputs = {k: str(v).lower() for k, v in selection.items()}
        self.assertEqual(dict(line.split("=", 1) for line in output.read_text().splitlines()), expected_outputs)
        return selection

    def assert_change(self, paths, expected):
        for path in paths:
            self.write(path)
        self.commit()
        self.assertEqual(self.run_selection(), expected)

    def test_docs_only_skip_builds(self):
        self.assert_change(["AGENTS.md", "CLAUDE.md", "agent/README.md", "docs/guide.md", "docs/image.png"], DOCS)

    def test_root_readme_runs_the_browser_suite_that_reads_it(self):
        self.assert_change(["README.md"], dict(DOCS, frontend=True))

    def test_root_claude_import_is_docs_only(self):
        self.assert_change(["CLAUDE.md"], DOCS)

    def test_markdown_outside_served_trees_is_docs_only(self):
        self.assert_change([".claude/sassy-dog/take-it.md", ".github/ISSUE_TEMPLATE/bug_report.md",
                            "brand/README.md", "tests/fixtures/README.md", "CONTRIBUTING.md"], DOCS)

    def test_served_markdown_keeps_its_own_rule(self):
        self.assert_change(["app/ui/notes.md"], dict(DOCS, frontend=True))

    def test_site_markdown_is_not_ignored(self):
        self.assert_change(["site/notes.md"], FULL)

    def test_claude_config_that_is_not_markdown_forces_full_suite(self):
        self.assert_change([".claude/settings.json"], FULL)

    def test_dependabot_config_skips_builds(self):
        self.assert_change([".github/dependabot.yml"], DOCS)

    def test_dependency_automation_workflows_skip_builds(self):
        self.assert_change([
            ".github/workflows/dependabot-auto-merge.yml", ".github/workflows/deps-cadence.yml",
            ".github/workflows/deps-cadence-impl.yml", ".github/workflows/deps-cadence-codegen.yml",
            ".github/workflows/dependabot-cargo-lockfile.yml", ".github/workflows/lockfile-sync-npm.yml",
        ], DOCS)

    def test_near_misses_of_dependency_automation_force_full_suite(self):
        for path in (".github/dependabot.yaml", ".github/workflows/dependabot-auto-merge.yaml",
                     ".github/workflows/release.yml", ".github/workflows/lockfile-sync-npm.yml.bak",
                     "nested/.github/workflows/lockfile-sync-npm.yml"):
            with self.subTest(path=path):
                self.write(path)
                self.commit()
                self.assertEqual(self.run_selection(), FULL)
                self.git("reset", "-q", "--hard", self.base)

    def test_config_only_pr_and_queue_group_select_nothing(self):
        self.write(".claude/sassy-dog/take-it.md")
        self.write(".github/dependabot.yml")
        head = self.commit()
        pull = {"pull_request": {"base": {"sha": self.base}, "head": {"sha": head}}}
        group = {"merge_group": {"base_sha": self.base, "head_sha": head}}
        self.assertEqual(self.run_selection("pull_request", pull), DOCS)
        self.assertEqual(self.run_selection("merge_group", group), DOCS)

    def test_agent_code_excludes_app_work(self):
        self.assert_change(["agent/src/main.rs", "agent/tests/new_test.rs", "agent/README.md"], AGENT)

    def test_agent_build_script_rebuilds_agent(self):
        self.assert_change(["agent/build.rs"], AGENT)

    def test_agent_current_key_checks_both_consumers_and_release_tooling(self):
        self.assert_change(["agent/release-signing-key.pub"], FULL)

    def test_agent_standby_key_checks_both_consumers_and_release_tooling(self):
        self.assert_change(["agent/release-signing-key-next.pub"], FULL)

    def test_agent_deploy_runs_helpers_without_compilers(self):
        self.assert_change(["agent/deploy/install.sh", "agent/deploy/job.plist"], dict(DOCS, helpers=True))

    def test_frontend_only_does_not_build_native_bundles(self):
        self.assert_change(["app/ui/app.js", "app/ui/app.css"], dict(DOCS, frontend=True))

    def test_frontend_tests_select_browser_suite(self):
        self.assert_change(["tests/frontend/example.spec.js", "tests/frontend/package-lock.json"], dict(DOCS, frontend=True))

    def test_app_backend_selects_workspace_and_bundle(self):
        self.assert_change(["app/src-tauri/src/main.rs"], APP)

    def test_bundle_configuration_selects_workspace_and_bundle(self):
        self.assert_change(["app/src-tauri/tauri.conf.json", "app/src-tauri/icons/icon.png"], APP)

    def test_app_only_crate_does_not_build_linux_agent(self):
        self.assert_change(["crates/app-only/src/lib.rs"], APP)

    def test_shell_a_crate_embeds_is_linted_too(self):
        self.assert_change(["crates/hostsetup/remote/host.sh"], dict(APP, helpers=True))

    def test_transitive_agent_dependency_selects_both_products(self):
        self.assert_change(["crates/indirect/src/lib.rs"], dict(APP, agent_rust=True))

    def test_target_specific_path_dependency_is_followed(self):
        self.write("agent/Cargo.toml", '[target.\'cfg(target_os = "macos")\'.dependencies]\nnative = {path="../crates/native"}\n')
        self.write("crates/native/Cargo.toml", '[package]\nname="native"\n')
        self.base = self.commit()
        self.assert_change(["crates/native/src/lib.rs"], dict(APP, agent_rust=True))

    def test_mixed_changes_take_union(self):
        self.assert_change(["agent/src/main.rs", "app/ui/app.js"], dict(AGENT, frontend=True))

    def test_shared_build_inputs_force_full_suite(self):
        self.assert_change(["Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml"], FULL)

    def test_workflow_or_selector_changes_force_full_suite(self):
        self.assert_change([".github/workflows/ci.yml", "scripts/ci_changes.py"], FULL)

    def test_unknown_paths_force_full_suite(self):
        self.assert_change(["new-component/input.dat"], FULL)

    def test_code_under_docs_is_not_ignored(self):
        self.assert_change(["docs/helper.py"], FULL)

    def test_agent_build_helper_checks_linking_and_scripts(self):
        self.assert_change(["scripts/build-agent.sh"], dict(AGENT, helpers=True))

    def test_app_build_helper_checks_bundle_and_scripts(self):
        self.assert_change(["scripts/build.sh"], dict(APP, helpers=True))

    def test_dmg_layout_test_runs_app_checks(self):
        self.assert_change(["scripts/dmg-layout-test.sh"], dict(APP, helpers=True))

    def test_notarize_outcome_test_runs_app_checks(self):
        self.assert_change(["scripts/notarize-outcome-test.sh"], dict(APP, helpers=True))

    def test_shared_script_forces_full_suite(self):
        self.assert_change(["scripts/config.sh"], FULL)

    def test_deleted_code_is_selected(self):
        (self.repo / "agent/src/main.rs").unlink()
        self.commit()
        self.assertEqual(self.run_selection(), AGENT)

    def test_rename_out_of_code_keeps_source_coverage(self):
        self.write("docs/keep.md")
        self.git("mv", "agent/src/main.rs", "docs/renamed.md")
        self.commit()
        self.assertEqual(self.run_selection(), AGENT)

    def test_paths_are_not_truncated_at_api_file_limit(self):
        self.assert_change([f"docs/{n}.md" for n in range(310)] + ["agent/src/main.rs"], AGENT)

    def test_newline_in_filename_does_not_hide_code(self):
        self.assert_change(["agent/src/odd\nname.rs"], AGENT)

    def test_pr_uses_merge_base_not_unrelated_base_changes(self):
        self.write("docs/pr.md")
        head = self.commit()
        self.git("checkout", "-q", "--detach", self.base)
        self.write("Cargo.lock")
        new_base = self.commit()
        payload = {"pull_request": {"base": {"sha": new_base}, "head": {"sha": head}}}
        self.assertEqual(self.run_selection("pull_request", payload), DOCS)

    def test_merge_group_includes_all_group_changes(self):
        self.write("agent/src/main.rs")
        self.commit()
        self.write("app/ui/app.js")
        head = self.commit()
        payload = {"merge_group": {"base_sha": self.base, "head_sha": head}}
        self.assertEqual(self.run_selection("merge_group", payload), dict(AGENT, frontend=True))

    def test_missing_or_zero_base_falls_back_to_full(self):
        for payload in ({}, {"before": "0" * 40, "after": self.base}, {"before": "a" * 40, "after": self.base}):
            with self.subTest(payload=payload):
                self.assertEqual(self.run_selection(payload=payload), FULL)

    def test_untrusted_revision_is_not_a_git_option(self):
        self.assertEqual(self.run_selection(payload={"before": "--help", "after": self.base}), FULL)

    def test_manual_or_unknown_event_runs_full_suite(self):
        self.assertEqual(self.run_selection("workflow_dispatch", {}), FULL)
        self.assertEqual(self.run_selection("unrecognized", {}), FULL)

    def test_broken_dependency_graph_falls_back_to_full(self):
        self.write("crates/shared/Cargo.toml", "not valid TOML [")
        self.base = self.commit()
        self.assert_change(["crates/indirect/src/lib.rs"], FULL)

    def test_empty_diff_needs_only_lightweight_checks(self):
        self.commit()
        self.assertEqual(self.run_selection(), DOCS)


    def test_forced_full_selects_everything_whatever_changed(self):
        # What release.yml's call does (#926): a tag push's `before` is all zeros,
        # and a docs-only or empty diff would select nothing. Forcing wins over
        # all of them, with and without a readable event.
        self.write("README.md", "changed\n")
        self.commit()
        for event, payload in (
            ("push", {"before": self.base, "after": self.git("rev-parse", "HEAD")}),
            ("push", {"before": "0" * 40, "after": self.git("rev-parse", "HEAD")}),
            ("push", {}),
            ("pull_request", {}),
        ):
            with self.subTest(event=event, payload=payload):
                self.assertEqual(self.run_selection(event, payload, force_full="true"), FULL)

    def test_only_the_literal_true_forces_the_full_suite(self):
        # ci.yml hands `inputs.full` through as a string: empty on a push, a PR
        # or a dispatch, which must keep selecting by path.
        self.write("AGENTS.md")
        self.commit()
        for value in ("", "false", "True", "1"):
            with self.subTest(value=value):
                self.assertEqual(self.run_selection(force_full=value), DOCS)


class ReleaseGateWorkflowTests(unittest.TestCase):
    """release.yml's test gate and ci.yml's side of it, read as text (#926).

    No YAML library is assumed, so these are line-shaped assertions over the two
    files. They pin the properties the gate rests on, not the whole grammar.
    """

    ROOT = SCRIPT.resolve().parents[1]

    # A top-level job (or workflow key) at two-space indent: bare, single- or
    # double-quoted, with an optional trailing comment. Groups 1-3 are the name.
    KEY = re.compile(r"""^  (?:"([^"\n]+)"|'([^'\n]+)'|([A-Za-z0-9_-]+)):[ \t]*(?:#.*)?$""", re.M)

    @classmethod
    def job_names(cls, section):
        return [next(g for g in m.groups() if g) for m in cls.KEY.finditer(section)]

    @classmethod
    def job(cls, text, name):
        """The text of one top-level job, from its key to the next job (or EOF)."""
        keys = list(cls.KEY.finditer(text))
        for i, match in enumerate(keys):
            if next(g for g in match.groups() if g) == name:
                end = keys[i + 1].start() if i + 1 < len(keys) else len(text)
                return text[match.start():end]
        raise AssertionError(f"job {name} not found")

    @staticmethod
    def job_field(body, key):
        """A job-level (four-space) key's whole value, block-scalar and list
        continuation lines included, comments dropped; None when absent."""
        lines = body.split("\n")
        for i, line in enumerate(lines):
            match = re.match(rf"^    {re.escape(key)}:[ \t]*(.*)$", line)
            if not match:
                continue
            first = match.group(1)
            if not first.lstrip().startswith(("|", ">")):
                first = re.sub(r"\s#.*$", "", first)
            parts = [first]
            for rest in lines[i + 1:]:
                if rest.strip() and not rest.startswith("     "):
                    # A line at four spaces or fewer ends the value, except a
                    # `- item` of a block list, which is indented by exactly four.
                    if not re.match(r"^    - ", rest):
                        break
                if rest.strip().startswith("#"):
                    continue
                parts.append(rest.strip())
            return " ".join(p for p in parts if p)
        return None

    @staticmethod
    def declared_outputs(ci):
        changes = ReleaseGateWorkflowTests.job(ci, "changes")
        block = re.search(r"(?m)^    outputs:\n((?:      .*\n?)+)", changes)
        assert block, "the `changes` job declares no outputs"
        return set(re.findall(r"(?m)^      ([A-Za-z0-9_]+):", block.group(1)))

    @staticmethod
    def needed_jobs(value):
        names = re.sub(r"[\[\],'\"]|(?:^|\s)-(?=\s)", " ", value).split()
        return set(names)

    @classmethod
    def gate_violations(cls, ci, gate_jobs):
        """Every way a gate job of `ci` could be skipped or excused unnoticed."""
        found = []
        outputs = cls.declared_outputs(ci)
        allowed_needs = {"changes"} | set(gate_jobs)
        for name in sorted(gate_jobs):
            body = cls.job(ci, name)
            if cls.job_field(body, "continue-on-error") is not None:
                found.append(f"{name}: continue-on-error lets the job fail without failing the run")
            for need in sorted(cls.needed_jobs(cls.job_field(body, "needs") or "") - allowed_needs):
                found.append(f"{name}: needs {need}, which is not `changes` or a gate job")
            condition = cls.job_field(body, "if")
            if condition is None:
                continue
            wrapped = re.fullmatch(r"\$\{\{(.*)\}\}", re.sub(r"^[>|][-+]?\s*", "", condition.strip()))
            if not wrapped or "${{" in wrapped.group(1) or "}}" in wrapped.group(1):
                found.append(f"{name}: condition must be exactly one ${{{{ ... }}}} expression, not {condition!r}")
                continue
            rest = re.sub(r"'[^']*'", "", wrapped.group(1))
            for ref in re.findall(r"needs\.changes\.outputs\.([A-Za-z0-9_]+)", rest):
                if ref not in outputs:
                    found.append(f"{name}: condition reads an output `changes` does not declare: {ref}")
            rest = re.sub(r"needs\.changes\.outputs\.[A-Za-z0-9_]+|\balways\(\)", "", rest)
            leftover = sorted(set(re.findall(r"[A-Za-z_][A-Za-z0-9_.]*(?:\(\))?", rest)))
            if leftover:
                found.append(
                    f"{name}: condition may read only always() and declared "
                    f"needs.changes.outputs.*, not {', '.join(leftover)}"
                )
        return found

    def release(self):
        return (self.ROOT / ".github/workflows/release.yml").read_text()

    def ci(self):
        return (self.ROOT / ".github/workflows/ci.yml").read_text()

    def test_the_gate_calls_ci_with_full_selection_and_no_credentials(self):
        gate = self.job(self.release(), "tests")
        self.assertRegex(gate, r"(?m)^    uses: \./\.github/workflows/ci\.yml$")
        self.assertRegex(gate, r"(?m)^      full: true$")
        code = re.sub(r"(?m)^\s*#.*$", "", gate)
        for forbidden in ("environment:", "secrets:", "secrets.", "inherit"):
            with self.subTest(forbidden=forbidden):
                self.assertNotIn(forbidden, code)

    def test_both_signing_jobs_wait_for_the_gate(self):
        release = self.release()
        for name in ("release", "release-windows"):
            with self.subTest(job=name):
                body = self.job(release, name)
                self.assertRegex(body, r"(?m)^    needs: tests$")
                self.assertRegex(body, r"(?m)^    environment: prd$")

    def test_no_job_level_condition_can_bypass_the_gate(self):
        # `if: always()` or `if: ${{ !cancelled() }}` on a signing job would sign
        # after a red suite; `publish` must not skip the wait either. Step-level
        # `if:` lines are indented deeper and do not match.
        release = self.release()
        for name in ("release", "release-windows", "publish"):
            with self.subTest(job=name):
                self.assertNotRegex(self.job(release, name), r"(?m)^    if:")

    # The jobs of ci.yml that gate a release, and the ones that opt out with
    # `!inputs.full`. Every ci.yml job must be in exactly one of these.
    GATE_JOBS = {"changes", "agent-tests", "rust-workspace", "windows-tests", "secrets-guard"}
    OPT_OUT_JOBS = {"frontend-webkit", "macos-bundle", "native-window"}

    def test_the_gate_is_exactly_the_jobs_ci_declares(self):
        ci = self.ci()
        jobs_section = ci.split("\njobs:\n", 1)[1]
        declared = set(self.job_names(jobs_section))
        self.assertEqual(
            declared, self.GATE_JOBS | self.OPT_OUT_JOBS,
            "ci.yml's jobs changed: decide whether each added job gates releases "
            "(release.yml calls ci.yml) and add it to GATE_JOBS, or opt it out with "
            "`!inputs.full` in its `if:` and add it to OPT_OUT_JOBS; remove deleted jobs.",
        )

    def test_gate_jobs_cannot_be_skipped_or_excused(self):
        self.assertEqual(self.gate_violations(self.ci(), self.GATE_JOBS), [])

    def test_opt_out_jobs_opt_out_explicitly(self):
        ci = self.ci()
        for name in sorted(self.OPT_OUT_JOBS):
            with self.subTest(job=name):
                condition = self.job_field(self.job(ci, name), "if")
                self.assertTrue(condition and "!inputs.full" in condition)

    # Negative controls: each mutates a copy of ci.yml's text, never the file,
    # and the assertion above must reject it.
    def mutated(self, old, new, count=1):
        ci = self.ci()
        self.assertIn(old, ci, "the mutation's anchor is gone from ci.yml; update the control")
        return ci.replace(old, new, count)

    def assert_rejected(self, ci, fragment):
        found = self.gate_violations(ci, self.GATE_JOBS)
        self.assertTrue(any(fragment in f for f in found), f"expected {fragment!r} in {found}")

    def test_control_multi_line_condition_that_opts_out(self):
        ci = self.mutated(
            "  rust-workspace:\n    needs: changes\n    if: ${{",
            "  rust-workspace:\n    needs: changes\n    if: >-\n      ${{ !inputs.full }}\n    # was: ${{",
        )
        self.assert_rejected(ci, "rust-workspace: condition may read only")

    def test_control_continue_on_error(self):
        ci = self.mutated("  windows-tests:\n    needs: changes\n",
                          "  windows-tests:\n    needs: changes\n    continue-on-error: true\n")
        self.assert_rejected(ci, "windows-tests: continue-on-error")

    def test_control_conditions_that_are_false_without_reading_the_event(self):
        for replacement in ("'!inputs.full'", "'false'", '"false"'):
            with self.subTest(quoted=replacement):
                ci = self.mutated("    if: ${{ always() }}\n    name: Secrets guard",
                                  f"    if: {replacement}\n    name: Secrets guard")
                self.assert_rejected(ci, "secrets-guard: condition must be exactly one")
        for replacement in ("false", "${{ needs.changes.outputs.agnet_rust == 'true' }}",
                            "${{ inputs.full != true }}", "${{ !cancelled() }}"):
            with self.subTest(condition=replacement):
                ci = self.mutated("    if: ${{ always() }}\n    name: Secrets guard",
                                  f"    if: {replacement}\n    name: Secrets guard")
                self.assertTrue(self.gate_violations(ci, self.GATE_JOBS))
        ci = self.mutated("needs.changes.outputs.agent_rust == 'true'", "needs.changes.outputs.agnet_rust == 'true'")
        self.assert_rejected(ci, "agnet_rust")

    def test_control_needs_naming_an_opt_out_job(self):
        for replacement in ("[changes, macos-bundle]", "frontend-webkit", "\n      - changes\n      - macos-bundle"):
            with self.subTest(needs=replacement):
                ci = self.mutated("  agent-tests:\n    needs: changes\n",
                                  f"  agent-tests:\n    needs: {replacement}\n")
                self.assertTrue(any("not `changes` or a gate job" in f
                                    for f in self.gate_violations(ci, self.GATE_JOBS)))

    def test_control_quoted_or_commented_job_keys_are_still_counted(self):
        for key in ('  "new-job":', "  'new-job':", "  new-job:  # why"):
            with self.subTest(key=key):
                ci = self.mutated("  secrets-guard:\n", f"{key}\n    marker-928: x\n  secrets-guard:\n")
                self.assertIn("new-job", self.job_names(ci.split("\njobs:\n", 1)[1]))
                self.assertNotIn("marker-928: x", self.job(ci, "agent-tests"))
                self.assertIn("marker-928: x", self.job(ci, "new-job"))
                self.assertNotIn("marker-928: x", self.job(ci, "secrets-guard"))
        # The job before a new key must not read on into it.
        ci = self.mutated("  secrets-guard:\n", '  "new-job":\n    if: false\n  secrets-guard:\n')
        self.assertNotIn("if: false", self.job(ci, "windows-tests"))

    def test_ci_forces_selection_from_its_input_and_stays_secret_free(self):
        ci = self.ci()
        self.assertRegex(ci, r"(?m)^  workflow_call:$")
        self.assertRegex(self.job(ci, "changes"), r"CI_FORCE_FULL: \$\{\{ inputs\.full \}\}")
        self.assertNotIn("secrets.", ci)
        self.assertNotRegex(ci, r"(?m)^\s+environment:")

    def test_webkit_the_unsigned_bundle_and_the_window_harness_stay_out_of_the_gate(self):
        ci = self.ci()
        for name in ("frontend-webkit", "macos-bundle", "native-window"):
            with self.subTest(job=name):
                self.assertIn("!inputs.full", self.job(ci, name))


class RequiredGuardTests(unittest.TestCase):
    """Execute the actual workflow guard, including failure/cancellation cases."""

    def run_guard(self, result="success", outputs=None):
        workflow = (SCRIPT.resolve().parents[1] / ".github/workflows/ci.yml").read_text()
        code = workflow.split("python3 -B - <<'PYTHON'\n", 1)[1].split("          PYTHON", 1)[0]
        outputs = {key: str(value).lower() for key, value in DOCS.items()} if outputs is None else outputs
        return subprocess.run(
            [sys.executable, "-c", textwrap.dedent(code)], capture_output=True,
            env=dict(os.environ, SELECT_RESULT=result, SELECT_OUTPUTS=json.dumps(outputs)),
        ).returncode

    def test_valid_docs_selection_passes(self):
        self.assertEqual(self.run_guard(), 0)

    def test_valid_full_selection_passes(self):
        self.assertEqual(self.run_guard(outputs={k: str(v).lower() for k, v in FULL.items()}), 0)

    def test_failed_cancelled_and_skipped_selection_blocks_merge(self):
        for result in ("failure", "cancelled", "skipped", ""):
            with self.subTest(result=result):
                self.assertNotEqual(self.run_guard(result=result), 0)

    def test_missing_or_malformed_outputs_block_merge(self):
        valid = {k: str(v).lower() for k, v in DOCS.items()}
        for outputs in ({}, dict(valid, frontend="maybe"), dict(valid, rust_scope="unknown"),
                        dict(valid, unexpected="true"), {k: v for k, v in valid.items() if k != "bundle"}):
            with self.subTest(outputs=outputs):
                self.assertNotEqual(self.run_guard(outputs=outputs), 0)


if __name__ == "__main__":
    unittest.main()
