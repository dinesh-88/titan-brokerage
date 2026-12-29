"""Check the real Cargo graphs, including local dependencies outside each workspace."""
import json
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[1]
shared = {"titan-fix": "fix-engine", "titan-domain": "shared/domain"}
for project in ("brokerage", "exchange", *shared.values()):
    base = root / project
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--locked", "--format-version", "1"], cwd=base))
    assert Path(meta["workspace_root"]) == base
    packages = {p["id"]: p for p in meta["packages"]}
    edges = {n["id"]: n["dependencies"] for n in meta["resolve"]["nodes"]}
    for key, p in packages.items():
        name = p["name"]
        if p["source"] is not None:
            continue
        path = Path(p["manifest_path"]).parent
        if key in meta["workspace_members"]:
            assert path.is_relative_to(base), path
        else:
            assert name in shared and path == root / shared[name], (project, name, path)
        if name in shared:
            assert path == root / shared[name], path
        todo, seen = list(edges[key]), set()
        while todo:
            dep = todo.pop()
            if dep not in seen:
                seen.add(dep)
                todo.extend(edges[dep])
        local = [packages[d] for d in seen if packages[d]["source"] is None]
        assert all(not any("bin" in t["kind"] for t in dep["targets"]) for dep in local)
        deps = {dep["name"] for dep in local}
        if name in {"titan-trading-core", "titan-matching", "titan-structure"}:
            assert deps <= {"titan-domain"}, (name, deps)
        if project == "brokerage":
            assert not ({name} | deps) & {"titan-simulator", "titan-matching"}
        if project == "exchange":
            assert {name} | deps <= {"titan-domain", "titan-fix", "titan-matching", "titan-simulator"}
    print(project, "boundaries passed")
