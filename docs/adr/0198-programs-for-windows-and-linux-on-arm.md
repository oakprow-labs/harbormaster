# 198. A release also carries programs for Windows and for Linux on Arm

Status: proposed, 2026-12-31; the workflow changes need the owner's approval. Adds to [ADR 0134](0134-release-carries-programs-for-linux.md) and [ADR 0061](0061-windows.md).

## Context
[ADR 0134](0134-release-carries-programs-for-linux.md) put programs for Linux x86-64 on the release page. The [plan](../plan.md) wants the same for Linux on Arm (BIN-2) and Windows (BIN-3) by 0.3.0.

## Decision
- `binaries.yml` gets a job for each. Both hold the same files as the Linux x86-64 archive, with a README for their system.
- **Linux on Arm** is built on `ubuntu-24.04-arm` in the same AlmaLinux 9 image. The pinned digest names all its platforms, arm64 among them. So these programs too need glibc 2.34 or newer. The file is `harbormaster-<version>-aarch64-linux.tar.gz`.
- **Windows** is built on `windows-latest`. The file is `harbormaster-<version>-x86_64-windows.zip`, because Windows opens a zip with a double click.
- **The Windows programs have the C runtime linked in** (`-C target-feature=+crt-static`). Otherwise they need [`VCRUNTIME140.dll`](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist), which Windows does not come with, and would not start on a PC without it. The build machine has it, so the smoke test cannot notice: `release_archive.py` refuses an `.exe` that names that library.
- The Windows programs are not signed. The README in the archive says so.
- `attest` signs the zip too. `attach` needs no change.

## Rejected
- A `.tar.gz` for Windows: Windows 10 can unpack it, but only on the command line in most versions. The author's own.
- Asking the user to install Microsoft's Visual C++ package first: one more step, and the start fails with a message about a missing file until then. The author's own.
- Waiting with Windows until the programs can be signed, as for the Mac: the plan only holds the Mac back.
- One job with a table of systems: the steps differ in shell, container and unpacking. The author's own.
- Attaching what is ready when one system's build fails: a release page with some of its files, and more conditions in `release.yml`. The author's own.

## Consequences
- **Nothing here has run on GitHub, on Windows or on Arm yet.** The first pull request with these jobs shows whether they work. BIN-2 and BIN-3 stay open until a downloaded program was tried.
- If the build for one system fails, no programs are attached for any until it is run again and passes. The publish is not affected.
- The tests on Windows use the C runtime as a separate library. Only the smoke test uses the programs as they are shipped.
- Windows may warn about a program that is not signed.
- Revisit: if the warning keeps people away, sign the programs; that needs a certificate, a secret and an approval. If one system's build fails often, let `attach` go on without it; that is a change to `release.yml`.
