import json, re, subprocess, sys, time
sys.path.insert(0, "tests/compare")
from mcp_client import Server

s = Server(["target/release/browser-control-mcp", "--headless", "--idle-timeout", "3s"], timeout=60)


def default_instance():
    t = s.call("list_instances", {}).text
    return [i for i in json.loads(t[t.index("["):]) if i["id"] == "default"][0]


def running_profiles():
    out = subprocess.run(["ps", "-o", "args=", "--sid", str(s.proc.pid)], capture_output=True, text=True).stdout
    return sorted(set(re.findall(r"--user-data-dir=(\S+)", out)))


try:
    s.call("evaluate_js", {"expression": "1"})
    d1 = default_instance()
    p1 = running_profiles()
    print("before: port", d1.get("port"), "profile_dir", d1.get("profile_dir"), "| Chrome runs with", p1)
    time.sleep(10)
    s.call("list_tabs", {})
    d2 = default_instance()
    p2 = running_profiles()
    print("after relaunch: port", d2.get("port"), "profile_dir", d2.get("profile_dir"), "| Chrome runs with", p2)
    bad = p2 and d2.get("profile_dir") is None
    if bad:
        print("BUG: list_instances shows no profile_dir for the relaunched default Chrome instance")
    sys.exit(1 if bad else 0)
finally:
    s.close()
