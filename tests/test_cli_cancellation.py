from __future__ import annotations

import io
import json

from paperforge_trans import cli
from paperforge_trans.translate import WorkflowCancelled


def test_cancel_stdin_emits_cancelled_event_and_returns_130(monkeypatch, capsys):
    monkeypatch.setattr(cli.sys, "stdin", io.StringIO("cancel\n"))

    def cancelled(request, *, progress=None):
        assert request.cancel_event is not None
        assert request.cancel_event.wait(1)
        raise WorkflowCancelled("cancelled")

    monkeypatch.setattr(cli, "transform", cancelled)
    status = cli.main(["translate", "input.pdf", "--output", "out", "--provider", "mock", "--events", "--cancel-stdin"])
    assert status == 130
    assert json.loads(capsys.readouterr().out) == {"event": "cancelled"}


def test_cancel_without_events_returns_130_and_reports_stderr(monkeypatch, capsys):
    def cancelled(request, *, progress=None):
        raise WorkflowCancelled("cancelled")

    monkeypatch.setattr(cli, "transform", cancelled)
    status = cli.main(["translate", "input.pdf", "--output", "out", "--provider", "mock"])
    captured = capsys.readouterr()
    assert status == 130
    assert captured.out == ""
    assert captured.err.strip() == "cancelled"
