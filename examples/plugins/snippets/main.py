"""定型文の補完: ; の後に打った語で始まる定型文を候補にする"""

import datetime

import robsidian


def snippets():
    now = datetime.datetime.now()
    return {
        "today": (now.strftime("%Y-%m-%d"), "今日の日付"),
        "now": (now.strftime("%H:%M"), "今の時刻"),
        "tomorrow": ((now + datetime.timedelta(days=1)).strftime("%Y-%m-%d"), "明日の日付"),
        "arrow": ("→", "矢印"),
        "check": ("- [ ] ", "タスク"),
        "hr": ("\n---\n", "水平線"),
    }


@robsidian.handler
def handle(req):
    if req.get("kind") != "completion":
        return {}
    prefix = req.get("prefix", "").lower()
    items = [
        {"label": name, "insert": text, "detail": f"{detail}（{text.strip()}）"}
        for name, (text, detail) in snippets().items()
        if name.startswith(prefix)
    ]
    return {"items": items}


robsidian.run()
