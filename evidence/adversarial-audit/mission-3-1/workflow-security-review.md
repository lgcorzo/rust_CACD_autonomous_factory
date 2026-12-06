# Workflow Security Review (`WIKI-001`)

## `.github/workflows/docs-to-wiki.yml` & `scripts/prepare_wiki_for_github.py`

1. **Containment Hardening**: `export_wiki_reverse` in `scripts/prepare_wiki_for_github.py` now skips symlinks (`os.path.islink`) and enforces `os.path.realpath` containment inside `repo_wiki_dir`.
2. **Remaining Limitation (`PARTIAL`)**: `job-sync-wiki-to-repo` still triggers on `gollum` with `WIKI_PERSONAL_ACCESS_TOKEN` (`contents: write`, `pull-requests: write`) and `repo-sync/pull-request@v2`. Restricting GitHub Wiki editing to collaborators in repository settings is an external configuration dependency.
