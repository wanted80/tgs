"""Run the release workflow's actual Bash steps offline with a fake gh verifier."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import textwrap

workflow = (Path(__file__).parents[1] / "workflows/release.yml").read_text()


def shell_step(name):
    step = workflow.split(f"      - name: {name}\n", 1)[1].split("\n      - ", 1)[0]
    return textwrap.dedent(step.split("        run: |\n", 1)[1])


describe = shell_step("Describe the audited release source")
verify = shell_step("Verify the signed source before upload")
assert workflow.index("steps.provenance.outputs.bundle-path") < workflow.index("gh release upload")
assert "predicate-path: ${{ runner.temp }}/provenance.json" in workflow
assert "AUDITED_REVISION: ${{ needs.preflight.outputs.revision }}" in workflow.split("  upload:\n")[1]

# A manual retry on main may use a workflow newer than the audited tag.
revision = "a" * 40
main = "b" * 40
tag = "v1.2.3"
target = "x86_64-unknown-linux-gnu"
repo = "example/project"
workflow_source = f"git+https://github.com/{repo}@refs/heads/main"
source = f"git+https://github.com/{repo}@refs/tags/{tag}"
with tempfile.TemporaryDirectory() as work:
    root = Path(work)
    env = dict(
        PATH=os.environ["PATH"],
        GITHUB_SERVER_URL="https://github.com",
        GITHUB_REPOSITORY=repo,
        GITHUB_REPOSITORY_ID="12345",
        GITHUB_REPOSITORY_OWNER_ID="678",
        GITHUB_REF="refs/heads/main",
        GITHUB_RUN_ID="42",
        GITHUB_RUN_ATTEMPT="2",
        RUNNER_ENVIRONMENT="github-hosted",
        RUNNER_TEMP=work,
        AUDITED_REVISION=revision,
        RELEASE_TAG=tag,
        TARGET=target,
        BUNDLE="test-bundle",
    )

    def generate(event, caller, workflow_sha):
        context = dict(
            env,
            GITHUB_EVENT_NAME=event,
            GITHUB_WORKFLOW_REF=f"{repo}/.github/workflows/{caller}@refs/heads/main",
            GITHUB_WORKFLOW_SHA=workflow_sha,
        )
        subprocess.run(["bash", "-ec", describe], cwd=root, env=context, check=True)
        predicate = json.loads((root / "provenance.json").read_text())
        definition = predicate["buildDefinition"]
        # https://github.com/actions/buildtypes/blob/main/workflow/v1/README.md
        assert definition["buildType"] == "https://actions.github.io/buildtypes/workflow/v1"
        assert definition["internalParameters"]["github"] == {
            "event_name": event,
            "repository_id": "12345",
            "repository_owner_id": "678",
            "runner_environment": "github-hosted",
        }
        assert definition["externalParameters"]["workflow"] == {
            "repository": f"https://github.com/{repo}",
            "path": f".github/workflows/{caller}",
            "ref": "refs/heads/main",
        }
        assert definition["resolvedDependencies"] == [
            {"uri": workflow_source, "digest": {"gitCommit": workflow_sha}},
            {"uri": source, "digest": {"gitCommit": revision}},
        ]
        assert definition["internalParameters"]["target"] == target
        assert predicate["runDetails"]["builder"]["id"] == (
            f"https://github.com/{repo}/.github/workflows/release.yml@refs/heads/main"
        )
        return context

    (root / "dist").mkdir()
    files = set()
    for name in ("tgs", "tgs-desktop"):
        archive = f"{name}-{tag}-{target}.tar.gz"
        files.update([f"dist/{name}", archive, f"{archive}.sha256"])
    for filename in files:
        (root / filename).touch()

    verifier = """
    gh() {
      [[ "$1 $2" == 'attestation verify' && "$4 $5" == "--bundle $BUNDLE" ]] || return 1
      echo "$3" >> checked
      cat verified.json
      [[ "$3" != "$FAIL_FILE" ]]
    }
    """

    def check(
        context, *, uri=source, commit=revision, workflow_sha=None, platform=target, fail_file=""
    ):
        predicate = json.loads((root / "provenance.json").read_text())
        definition = predicate["buildDefinition"]
        workflow_dep, release_dep = definition["resolvedDependencies"]
        if workflow_sha is not None:
            workflow_dep["digest"]["gitCommit"] = workflow_sha
        release_dep["uri"] = uri
        release_dep["digest"]["gitCommit"] = commit
        definition["internalParameters"]["target"] = platform
        result = [{"verificationResult": {"statement": {"predicate": predicate}}}]
        (root / "verified.json").write_text(json.dumps(result))
        return subprocess.run(
            ["bash", "-ec", verifier + verify], cwd=root, env=dict(context, FAIL_FILE=fail_file)
        ).returncode

    automatic = generate("push", "release-please.yml", revision)
    assert check(automatic) == 0
    assert set((root / "checked").read_text().splitlines()) == files
    (root / "checked").write_text("")

    retry = generate("workflow_dispatch", "release.yml", main)
    assert check(retry) == 0
    assert set((root / "checked").read_text().splitlines()) == files
    assert check(retry, commit=main) != 0
    assert check(retry, workflow_sha=revision) != 0
    assert check(retry, uri=source.replace(tag, "v1.2.4")) != 0
    assert check(retry, platform="wrong-platform") != 0
    assert check(retry, fail_file="dist/tgs-desktop") != 0

    for field in (
        "GITHUB_EVENT_NAME",
        "GITHUB_REPOSITORY_ID",
        "GITHUB_REPOSITORY_OWNER_ID",
        "RUNNER_ENVIRONMENT",
        "GITHUB_WORKFLOW_SHA",
    ):
        result = subprocess.run(
            ["bash", "-ec", describe], cwd=root, env={**retry, field: ""}, capture_output=True
        )
        assert result.returncode != 0, f"accepted empty {field}"
