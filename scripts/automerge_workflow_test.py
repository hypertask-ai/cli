#!/usr/bin/env python3
"""Behavioral tests for the default-branch auto-merge evaluator."""

from __future__ import annotations

import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "automerge.yml"


def workflow_script() -> str:
    contents = WORKFLOW.read_text(encoding="utf-8")
    marker = "        run: |\n"
    _, separator, script = contents.partition(marker)
    if not separator:
        raise AssertionError("auto-merge workflow has no run script")
    return textwrap.dedent(script)


class AutoMergeWorkflowTest(unittest.TestCase):
    def run_evaluator(
        self,
        check_state: str,
        *,
        check_type: str = "CheckRun",
        workflow_name: str = "CI",
        changed_files: int = 1,
        returned_files: int = 1,
        dispatch_exit: int = 0,
        changed_path: str = "",
    ) -> tuple[subprocess.CompletedProcess[str], str]:
        with tempfile.TemporaryDirectory(prefix="hypertask-automerge-test-") as directory:
            root = Path(directory)
            binary_dir = root / "bin"
            runner_temp = root / "runner"
            merge_log = root / "merges"
            binary_dir.mkdir()
            runner_temp.mkdir()

            gh = binary_dir / "gh"
            gh.write_text(
                """#!/usr/bin/env bash
set -u
if [ "$1 $2" = "pr view" ]; then
  if [[ " $* " == *" --json mergeable "* ]]; then echo MERGEABLE; exit 0; fi
  if [[ " $* " == *" --json labels -q "* ]]; then exit 0; fi
  if [ "$CHECK_STATE" = "MISSING" ]; then checks='[]';
  else checks=$(jq -cn --arg state "$CHECK_STATE" --arg type "$CHECK_TYPE" --arg workflow "$WORKFLOW_NAME" '[{__typename:$type,workflowName:$workflow,name:"test",conclusion:$state,startedAt:"2026-08-31T10:00:00Z"}]'); fi
  printf '{"number":42,"changedFiles":%s,"isDraft":false,"isCrossRepository":false,"mergeable":"MERGEABLE","baseRefName":"main","headRefOid":"%040d","headRepositoryOwner":{"login":"owner"},"labels":[],"statusCheckRollup":%s}\n' "$CHANGED_FILES" 0 "$checks"
  exit 0
fi
if [ "$1" = "api" ] && [[ " $* " == *"/pulls/42/files?"* ]]; then
  for ((index=0; index<RETURNED_FILES; index++)); do echo "${CHANGED_PATH:-rust/crates/ht-cli/src/file-$index.rs}"; done
  exit 0
fi
if [ "$1" = "api" ] && [[ " $* " == *"/check-runs"* ]]; then
  if [ "$CHECK_STATE" = "MISSING" ] || [ "$CHECK_TYPE" != "CheckRun" ]; then
    echo '{"total_count":0,"check_runs":[]}'
  elif [ "$CHECK_STATE" = "PENDING" ]; then
    jq -cn '{total_count:2,check_runs:[{id:99,name:"test",status:"completed",conclusion:"success",details_url:"https://github.com/owner/repository/actions/runs/122/job/455",app:{slug:"github-actions"}},{id:100,name:"test",status:"queued",conclusion:null,details_url:"https://github.com/owner/repository/actions/runs/123/job/456",app:{slug:"github-actions"}}]}'
  else
    jq -cn --arg conclusion "${CHECK_STATE,,}" '{total_count:1,check_runs:[{id:100,name:"test",status:"completed",conclusion:$conclusion,details_url:"https://github.com/owner/repository/actions/runs/123/job/456",app:{slug:"github-actions"}}]}'
  fi
  exit 0
fi
if [ "$1" = "api" ] && [[ " $* " == *"/actions/runs/123"* ]]; then
  jq -cn --arg name "$WORKFLOW_NAME" '{name:$name,head_sha:"0000000000000000000000000000000000000000",status:"completed",conclusion:"success"}'
  exit 0
fi
if [ "$1 $2" = "pr merge" ]; then printf 'merge %s\n' "$*" >> "$MERGE_LOG"; exit 0; fi
if [ "$1 $2" = "workflow run" ]; then printf 'dispatch %s\n' "$*" >> "$MERGE_LOG"; exit "$DISPATCH_EXIT"; fi
echo "unexpected gh call: $*" >&2
exit 2
""",
                encoding="utf-8",
            )
            gh.chmod(0o755)
            sleep = binary_dir / "sleep"
            sleep.write_text("#!/usr/bin/env bash\nexit 0\n", encoding="utf-8")
            sleep.chmod(0o755)

            result = subprocess.run(
                ["bash", "-c", workflow_script()],
                cwd=ROOT,
                env={
                    **os.environ,
                    "PATH": f"{binary_dir}:{os.environ['PATH']}",
                    "REPO": "owner/repository",
                    "EVENT": "workflow_dispatch",
                    "DISP_PR": "42",
                    "RUN_BRANCH": "",
                    "RUN_REPO": "",
                    "RUNNER_TEMP": str(runner_temp),
                    "CHECK_STATE": check_state,
                    "CHECK_TYPE": check_type,
                    "WORKFLOW_NAME": workflow_name,
                    "CHANGED_FILES": str(changed_files),
                    "RETURNED_FILES": str(returned_files),
                    "MERGE_LOG": str(merge_log),
                    "DISPATCH_EXIT": str(dispatch_exit),
                    "CHANGED_PATH": changed_path,
                },
                text=True,
                capture_output=True,
                check=False,
            )
            merges = merge_log.read_text(encoding="utf-8") if merge_log.exists() else ""
            return result, merges

    def test_successful_required_check_merges_exact_head(self) -> None:
        result, merges = self.run_evaluator("SUCCESS")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("MERGED #42", result.stdout)
        self.assertIn("--match-head-commit 0000000000000000000000000000000000000000", merges)

    def test_merge_dispatches_ci_on_main_once(self) -> None:
        for dispatch_exit in (0, 1):
            with self.subTest(dispatch_exit=dispatch_exit):
                result, merges = self.run_evaluator("SUCCESS", dispatch_exit=dispatch_exit)

                self.assertEqual(result.returncode, 0, result.stderr)
                merge, *dispatches = merges.splitlines()
                self.assertTrue(merge.startswith("merge pr merge 42 "), merges)
                self.assertEqual(dispatches, ["dispatch workflow run ci.yml --repo owner/repository --ref main"])
                warned = "::warning::Failed to dispatch post-merge CI on main" in result.stdout
                self.assertEqual(warned, dispatch_exit != 0, result.stdout)

    def test_non_green_required_check_blocks_merge(self) -> None:
        for state in ("FAILURE", "PENDING", "MISSING"):
            with self.subTest(state=state):
                result, merges = self.run_evaluator(state)

                self.assertEqual(result.returncode, 0, result.stderr)
                expected_state = "QUEUED" if state == "PENDING" else state
                self.assertIn(f"check test = {expected_state}", result.stdout)
                self.assertIn("skip: not all required checks green", result.stdout)
                self.assertEqual(merges, "")

    def test_forged_or_wrong_workflow_success_does_not_satisfy_gate(self) -> None:
        cases = (("StatusContext", "", "MISSING"), ("CheckRun", "Other", "INVALID"))
        for check_type, workflow_name, expected_state in cases:
            with self.subTest(check_type=check_type, workflow_name=workflow_name):
                result, merges = self.run_evaluator(
                    "SUCCESS", check_type=check_type, workflow_name=workflow_name
                )

                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f"check test = {expected_state}", result.stdout)
                self.assertEqual(merges, "")

    def test_incomplete_paginated_file_list_fails_closed(self) -> None:
        result, merges = self.run_evaluator(
            "SUCCESS", changed_files=301, returned_files=300
        )

        self.assertEqual(result.returncode, 1)
        self.assertIn("reports 301 changed files", result.stdout)
        self.assertEqual(merges, "")

    def test_install_and_release_files_need_a_manual_merge(self) -> None:
        scripts = ("install.sh", "install-fleet.sh", "fleet-pull.sh", "build-release.sh")
        for path in (".github/workflows/ci.yml", "npm/install.cjs", *(f"scripts/{name}" for name in scripts)):
            with self.subTest(path=path):
                result, merges = self.run_evaluator("SUCCESS", changed_path=path)

                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("skip: sensitive paths require manual merge", result.stdout)
                self.assertEqual(merges, "")

    def test_no_workflow_runs_on_a_self_hosted_runner(self) -> None:
        for workflow in sorted((ROOT / ".github" / "workflows").glob("*.y*ml")):
            with self.subTest(workflow=workflow.name):
                self.assertNotIn("self-hosted", workflow.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
