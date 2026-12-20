import json
import logging
import time
from concurrent.futures import CancelledError
from threading import Condition, Event, Thread


class JobQueue:
    def __init__(self, path, execute, archive, output_exists):
        self.path = path
        self.execute = execute
        self.archive = archive
        self.output_exists = output_exists
        self.changed = Condition()
        self.entries = json.loads(path.read_text(encoding="utf-8")) if path.exists() else []
        self.started = None
        self.progress = {}
        self.stop = Event()
        self.enabled = True
        Thread(target=self.work, name="lumina-gpu", daemon=True).start()

    def persist(self, entries):
        temporary = self.path.with_suffix(".tmp")
        temporary.write_text(json.dumps(entries, ensure_ascii=False), encoding="utf-8")
        temporary.replace(self.path)
        self.entries = entries
        self.changed.notify_all()

    def submit(self, entries):
        with self.changed:
            self.persist(self.entries + entries)

    def status(self, item):
        if self.started is None or self.entries[0]["id"] != item["id"]:
            return {"state": "queued", "message": "已提交，等待引擎开始。"}
        return {"state": "running", "message": "正在生成，首次运行需要加载模型。",
                "started_at": self.started, "stopping": self.stop.is_set(), **self.progress}

    def active(self):
        with self.changed:
            return [(item, self.status(item)) for item in self.entries]

    def update(self, payload):
        with self.changed:
            self.progress = payload

    def pause(self, paused):
        with self.changed:
            self.enabled = not paused
            self.changed.notify_all()

    def cancel(self, job):
        with self.changed:
            for item in self.entries:
                if item["id"] != job:
                    continue
                if self.output_exists(item):
                    return None
                if self.status(item)["state"] == "running":
                    self.stop.set()
                    return "stopping"
                self.archive(item, None)
                self.persist([entry for entry in self.entries if entry["id"] != job])
                return "cancelled"
        return None

    def work(self):
        while True:
            with self.changed:
                self.changed.wait_for(lambda: self.enabled and self.entries)
                item = self.entries[0]
                self.started = round(time.time() * 1000)
                self.progress = {}
                self.stop.clear()
            error = None
            try:
                if not self.output_exists(item):
                    self.execute(item, self.update, self.stop.is_set)
            except CancelledError:
                pass
            except Exception as failure:
                logging.exception("Job %s failed", item["id"])
                error = str(failure)
            elapsed = max(0, round(time.time() * 1000) - self.started)
            while True:
                try:
                    with self.changed:
                        self.archive(item, elapsed, error=None if self.stop.is_set() else error)
                        self.persist(self.entries[1:])
                        self.started = None
                    break
                except OSError:
                    logging.exception("Could not save job %s. Retrying.", item["id"])
                    time.sleep(2)
