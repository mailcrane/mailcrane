"""Tests that the Maestro mail flows (#2252) and the job that runs them use docs/dev-mail.md's account.

docs/dev-mail.md is the one place for the dev-mail account: the flows-mail job's MAIL_USER and
MAIL_PASSWORD, and the host and ports start-with-dev-mail.yaml types, must equal its table, so a
changed port or password fails CI rather than the nightly. The flows never hold the password or a
real address: it comes in as ${MAIL_PASSWORD}, and the only addresses are example.org/com ones.

Text-based, like the other workflow tests: CI's Python step has no PyYAML.

Run: python scripts/test_maestro_mail_env.py
"""

import json
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
MAESTRO = REPO / "android" / "maestro"
MAIL = MAESTRO / "mail"
START = MAESTRO / "common" / "start-with-dev-mail.yaml"
WORKFLOW = REPO / ".github" / "workflows" / "maestro.yml"
DOC = REPO / "docs" / "dev-mail.md"


def doc_row(label):
    """The `code` values of docs/dev-mail.md's first table row starting with label (as qa/account.ps1 reads it)."""
    for line in DOC.read_text(encoding="utf-8").splitlines():
        if re.match(r"^\|\s*" + re.escape(label), line):
            return re.findall(r"`([^`]+)`", line)
    raise AssertionError(f"docs/dev-mail.md has no row {label!r}")


def doc_account():
    user = next(v for v in doc_row("Email and user name") if v.startswith("test@"))
    return user, doc_row("Password")[0]


def flow_parts(path):
    """A Maestro file: its config lines and its command lines (the parts before and after `---`)."""
    lines = path.read_text(encoding="utf-8").splitlines()
    cut = lines.index("---")
    return lines[:cut], lines[cut + 1:]


def unquote(value):
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
        return value[1:-1]
    return value


def typed(path):
    """The text of every inputText in the flow, nested ones included."""
    _, steps = flow_parts(path)
    return [unquote(m.group(1)) for m in (re.match(r"^\s*-?\s*inputText:\s*(.+)$", l) for l in steps) if m]


def workflow_value(job_text, key):
    values = re.findall(r"^\s+" + key + r":\s*(.+)$", job_text, re.M)
    if len(values) != 1:
        raise AssertionError(f"flows-mail sets {key} {len(values)} times, not once")
    return unquote(values[0])


class MailEnvTest(unittest.TestCase):
    def test_workflow_account_is_the_doc_account(self):
        user, password = doc_account()
        text = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("\n  flows-mail:\n", text)
        job = text.split("\n  flows-mail:\n", 1)[1]
        self.assertEqual(workflow_value(job, "MAIL_USER"), user)
        self.assertEqual(workflow_value(job, "MAIL_PASSWORD"), password)
        self.assertIn("script: bash scripts/ci/maestro-mail.sh", job)

    def test_runner_script_passes_the_env_through(self):
        script = (REPO / "scripts" / "ci" / "maestro-mail.sh").read_text(encoding="utf-8")
        self.assertIn('-e "MAIL_USER=$MAIL_USER" -e "MAIL_PASSWORD=$MAIL_PASSWORD"', script)
        self.assertIn("dev-mail did not open port 1993", script)

    def test_start_flow_uses_the_doc_host_and_ssl_ports(self):
        imap, smtp = doc_row("IMAP server"), doc_row("SMTP server")
        values = typed(START)
        # The SSL/TLS ports, the first one each row names after the host.
        self.assertEqual(values.count(imap[0]), 2, "the IMAP and SMTP server fields")
        self.assertEqual(imap[0], smtp[0])
        self.assertIn(imap[1], values)
        self.assertIn(smtp[1], values)
        self.assertIn("${MAIL_USER}", values)
        self.assertIn("${MAIL_PASSWORD}", values)

    def test_every_mail_flow_starts_signed_in_to_dev_mail(self):
        flows = sorted(MAIL.glob("*.yaml"))
        self.assertEqual(len(flows), 4)
        for flow in flows:
            config, steps = flow_parts(flow)
            self.assertIn("appId: app.mailcrane.debug", config, flow.name)
            first = next(l for l in steps if l.startswith("- "))
            self.assertEqual(first, "- runFlow: ../common/start-with-dev-mail.yaml", flow.name)

    def test_screens_json_files_exist_and_needs_are_known(self):
        flows = json.loads((MAESTRO / "screens.json").read_text(encoding="utf-8"))["flows"]
        mail = set()
        for name, entry in flows.items():
            path = entry if isinstance(entry, str) else entry["file"]
            self.assertTrue((REPO / path).is_file(), f"{name}: {path}")
            if not isinstance(entry, str):
                self.assertEqual(entry.get("needs"), "dev-mail", name)
                mail.add(path)
        self.assertEqual(mail, {f"android/maestro/mail/{p.name}" for p in MAIL.glob("*.yaml")})

    def test_no_real_address_and_no_literal_password(self):
        _, password = doc_account()
        files = sorted(MAIL.glob("*.yaml")) + sorted((MAESTRO / "common").glob("*.yaml"))
        files.append(REPO / "scripts" / "ci" / "maestro-mail.sh")
        for path in files:
            text = path.read_text(encoding="utf-8")
            for domain in re.findall(r"[A-Za-z0-9._%+-]+@([A-Za-z0-9.-]+)", text):
                self.assertIn(domain.lower(), ("example.org", "example.com"), path.name)
            if path.suffix == ".yaml":
                for value in typed(path):
                    self.assertNotEqual(value, password, f"{path.name} types the password itself")


if __name__ == "__main__":
    unittest.main()
