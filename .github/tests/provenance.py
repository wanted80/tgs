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
source = f"git+https://github.com/{repo}@refs/tags/{tag}"
with tempfile.TemporaryDirectory() as work:
    root = Path(work)
    env = dict(
        PATH=os.environ["PATH"],
        GITHUB_SERVER_URL="https://github.com",
        GITHUB_REPOSITORY=repo,
        GITHUB_REF="refs/heads/main",
        GITHUB_WORKFLOW_REF=f"{repo}/.github/workflows/release.yml@refs/heads/main",
        GITHUB_WORKFLOW_SHA=main,
        GITHUB_RUN_ID="42",
        GITHUB_RUN_ATTEMPT="2",
        RUNNER_TEMP=work,
        AUDITED_REVISION=revision,
        RELEASE_TAG=tag,
        TARGET=target,
        BUNDLE="test-bundle",
    )
    subprocess.run(["bash", "-ec", describe], cwd=root, env=env, check=True)
    predicate = json.loads((root / "provenance.json").read_text())
    definition = predicate["buildDefinition"]
    assert definition["resolvedDependencies"] == [{"uri": source, "digest": {"gitCommit": revision}}]
    assert definition["internalParameters"]["github"]["workflow_sha"] == main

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

    def check(uri=source, commit=revision, platform=target, fail_file=""):
        definition["resolvedDependencies"] = [{"uri": uri, "digest": {"gitCommit": commit}}]
        definition["externalParameters"]["target"] = platform
        result = [{"verificationResult": {"statement": {"predicate": predicate}}}]
        (root / "verified.json").write_text(json.dumps(result))
        return subprocess.run(
            ["bash", "-ec", verifier + verify], cwd=root, env=dict(env, FAIL_FILE=fail_file)
        ).returncode

    assert check() == 0
    assert set((root / "checked").read_text().splitlines()) == files
    assert check(commit=main) != 0
    assert check(uri=source.replace(tag, "v1.2.4")) != 0
    assert check(platform="wrong-platform") != 0
    assert check(fail_file="dist/tgs-desktop") != 0
