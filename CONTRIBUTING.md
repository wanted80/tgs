# Contributing to tgs

Keep changes small, cross-platform, and easy to review. Never use real Telegram credentials in tests, fixtures, examples, issues, or commits.

## Development environment

Use the pinned container in `.devcontainer` through a compatible editor or run it directly.

```sh
docker build -t tgs-dev:1.101.0 .devcontainer
docker run --rm -v "$PWD:/workspace" -w /workspace tgs-dev:1.101.0 cargo test --workspace --locked --all-targets --all-features
```

With rustup, Cargo selects Rust 1.101.0 and the required components from `rust-toolchain.toml`. The container provides the same toolchain.

## Where tests belong

- Module unit tests cover parsing, validation, splitting, redaction, configuration invariants, and exact boundary behavior.
- `tests/transport.rs` uses a local HTTP server for Telegram success, malformed data, retry, timeout, redaction, and partial-delivery behavior. It must never contact the public network. Timeout fixtures withhold a response until explicit shutdown, with a bounded fallback; do not add sleeps or unbounded socket waits. Assert that a timeout is actually reported, not merely any network error.
- `tests/cli_e2e.rs` runs the compiled binary for stdin/stdout/stderr, exit-code, native environment decoding, cross-process configuration locking, and local configuration workflows.
- `tests/workflows.rs` provides the shared harness. The modules in `tests/workflows/` exercise individual commands with injected terminal I/O and local HTTP, including successful sends in every output mode, setup pairing/cancellation, and status. `tests/support` supplies a local server with explicit shutdown so missing requests do not leave the test process blocked in `accept()`.
- Setup regressions should execute the suggested follow-up command, not only
  inspect the saved file. Check environment overrides, destination choices,
  saved-versus-effective credential views, and status setting origins.
- Splitting tests include an independent exhaustive partition oracle: verify
  that feasible inputs are accepted, not only that successful output is valid.
  Cover Telegram-normalized empty characters, control rejection, byte-for-byte
  preservation, and fallback from newline preferences under tight chunk caps.
- `desktop/src/tests.rs` drives egui with synthetic frames, controlled inputs and a local HTTP server. Cover draft preservation, keyboard focus and the credential field when changing editors.
- `src/config/credentials.rs` uses an in-memory credential store in tests. Keep real keyrings and user profiles out of the automated suite.
- `tests/architecture.rs` protects the thin-binary/library boundary and prevents runtime test endpoints from entering production sources.

Prefer exact outcomes over `is_err()` alone: assert the error category, message, side effects, request count, and redaction behavior that matter. Every behavior change needs focused tests; every bug fix needs a regression test.

For a deeper periodic check, [cargo-mutants](https://mutants.rs/) can identify assertions that execute code without constraining its behavior:

```sh
cargo install --locked cargo-mutants
cargo mutants --all-features
```

Mutation testing is intentionally not a per-commit CI gate because a full run is expensive. Use it before significant releases or after changing validation, splitting, persistence, or retry logic; investigate every surviving mutant rather than chasing a percentage target.

## Required quality gates

Run these checks across both workspace packages before considering a change complete.

```sh
cargo fmt --all --check
cargo check --workspace --locked --all-targets --all-features
cargo clippy --workspace --locked --all-targets --all-features -- -D warnings
cargo test --workspace --locked --all-targets --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --locked --no-deps --all-features
cargo build --workspace --locked --release
cargo publish -p tgs-cli --locked --registry crates-io --dry-run
cargo audit --file Cargo.lock
```

Cargo checks direct dependency usage during the all-target build. The
`unused_dependencies` lint in `Cargo.toml` makes an unused dependency a build error.

Install the same audit version used by CI if needed.

```sh
cargo install cargo-audit --version 0.23.0 --locked
```

The Cargo publish dry run builds and verifies the CLI archive. Inspect its contents with `cargo package -p tgs-cli --list`.

## Pull requests and releases

- Release Please generates `CHANGELOG.md` in release pull requests. Describe user-visible changes in Conventional Commit messages and leave changelog edits to Release Please.
- Use [Conventional Commits](https://www.conventionalcommits.org/), such as `feat:`, `fix:`, `docs:`, `test:`, and `chore:`.
- Do not broaden dependencies without a concrete purpose and conservative features.
- Preserve stable exit-code categories and schema-versioned machine output.

CI runs the full stable suite on Linux, macOS, and Windows plus a Rust 1.100 MSRV job. Linux stable also denies rustdoc warnings and validates the crate package. A read-only workflow audits the lockfile on every pull request, on pushes to `main` and weekly. The binary and crates.io workflows each resolve the release tag to a commit and require the audit of that revision to pass. Keep maintenance warnings visible while tracking upstream updates.

On pushes to branches and pull requests the required `macos-latest / Rust stable` check runs on Intel macOS. It also compiles and links the ARM64 tests. Run **CI** manually to execute the suite on Apple Silicon. Tag pushes also run that native suite. Release builds and signing still use native runners for each architecture.

Release Please prepares version and changelog pull requests from Conventional
Commits. It must use `config-file` and `manifest-file` inputs: adding a
`release-type` workflow input bypasses the JSON configuration, including the
draft setting. The configuration keeps unprefixed `vX.Y.Z` tags and explicitly
creates the tag for each draft release.

After creating the draft, Release Please calls the reusable binary workflow with
its tag output. Release Please creates the tag before the draft exists, so the
workflow waits for that explicit call. The workflow checks that the
release is a mutable draft and builds separate CLI and desktop archives for each
of the five targets from that tag. It publishes only after all ten archives and
their SHA-256 checksums upload successfully. Each GitHub CLI operation
selects the repository explicitly. Runs for the same tag are serialized.

If a build or upload fails, the release stays a draft. Rerun failed jobs, or
dispatch **Release binaries** from `main` with the existing draft tag as the
`tag` input. Successful uploads can be replaced while the release remains a
draft. Once published, rerunning an upload is rejected at preflight; use a new
version for an already sealed release.

### Release signatures

Builds run on read-only jobs. A fresh runner downloads only the distribution files, signs the binaries when certificates are configured, creates archives and produces [signed GitHub attestations](https://github.com/actions/attest) for executables, archives and checksums. The release workflow needs write access to contents, attestations and the OIDC token. The signing jobs never run code from the release checkout.

To enable native code signing, configure the corresponding repository secrets for the release workflow.

| Platform | Required together |
| --- | --- |
| macOS | `MACOS_CERTIFICATE_P12_BASE64`, `MACOS_CERTIFICATE_PASSWORD`, `MACOS_SIGNING_IDENTITY` for a Developer ID Application certificate |
| Windows | `WINDOWS_CERTIFICATE_PFX_BASE64`, `WINDOWS_CERTIFICATE_PASSWORD` for an Authenticode certificate with a private key |

On a retry, the workflow may run at a newer commit on `main`. The build checks its checkout against the audited revision. Each signed SLSA statement names the release tag and commit in `buildDefinition.resolvedDependencies` and records the workflow commit separately. The upload job verifies the signed bundle for every file against the audited source and target. Run `python3 .github/tests/provenance.py` with Bash and jq to test this offline.

Without that platform’s secrets, the job still generates attestations. Partial credentials or a failed signature check block publication. The macOS step signs the executables with a timestamp and hardened runtime. It does not submit them for notarization. Keep certificates and passwords out of the repository, workflow logs and artifacts.

### Publish the CLI to crates.io

After the binary workflow publishes the GitHub release, it starts **Publish to crates.io** on `main`. The workflow checks that the stable release is public and immutable, then packages `tgs-cli` at the tag's version using the tagged Rust toolchain. The desktop app ships in the GitHub release archives.

Store `CARGO_REGISTRY_TOKEN` in the `crates-io` GitHub environment, with deployment restricted to the `main` branch. Scope the token to `tgs-cli`. The first upload needs `publish-new` and later versions need `publish-update`. [Manage crates.io tokens](https://crates.io/settings/tokens)

To publish an existing release or retry an interrupted upload, run **Publish to crates.io** on `main` with its tag. A retry skips an existing version when its checksum matches the tagged package and the version is active. After publication, install the CLI with `cargo install --locked tgs-cli`.

CI separately checks that Release Please uses manifest mode and that draft/tag
settings remain enabled. Workflow edits should also pass `actionlint`
(validated with 1.7.12).
