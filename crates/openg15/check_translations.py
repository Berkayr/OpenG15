"""Check the app's single-line @tr and PO entries, including format arguments."""
import json
import re
from pathlib import Path

root = Path(__file__).parent
messages = set()
for source in (root / "ui").rglob("*.slint"):
    messages.update(json.loads(m) for m in re.findall(r'@tr\(\s*("(?:\\.|[^"\\])*")', source.read_text()))
for language in ("tr", "de", "es", "pl", "fr", "it", "pt_BR", "ru", "uk", "ja", "zh_CN", "ko", "nl", "cs"):
    catalog = root / "lang" / language / "LC_MESSAGES/openg15.po"
    translations = {
        json.loads(msg): json.loads(value)
        for msg, value in re.findall(r'^msgid (".*")\nmsgstr (".*")$', catalog.read_text(), re.M)
    }
    missing = messages - {msg for msg, value in translations.items() if value}
    assert not missing, f"{language}: missing {sorted(missing)}"
    for msg in messages:
        args = lambda text: sorted(re.findall(r"\{\d*\}", text))
        assert args(msg) == args(translations[msg]), (language, msg)
    print(f"{language}: {len(messages)} messages, all translated")
