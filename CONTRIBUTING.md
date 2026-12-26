# Contributing

Outside contributions are not open yet: only collaborators can open pull requests here.

## The nightly run

Once a night `.github/workflows/nightly.yml` runs the full suite in release, repeats the crash and timing tests for 30 minutes, and mutates the code that changed (cargo-mutants). It reports on the "Nightly CI" issue: one failure in any repeat is a red night, a mutant that survives is only listed. It runs once the file is on `main`; `ci.yml` does not run the tests of its script, so after a change run `python3 -m unittest test_nightly` in `scripts/`.
