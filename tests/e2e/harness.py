"""What every e2e driver does around its scenario: record a PASS/FAIL for each check, print it as it
happens, and end with a tally and an exit code (1 if anything failed)."""
import sys

results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok), detail))
    print(f"  {'PASS' if ok else 'FAIL'}  {name}" + (f"   [{detail}]" if detail and not ok else ""), flush=True)
    return ok


def finish():
    """Prints how many checks passed and exits, with 1 if any failed."""
    failed = [r for r in results if not r[1]]
    print(f"\n{len(results) - len(failed)}/{len(results)} checks passed")
    sys.exit(1 if failed else 0)
