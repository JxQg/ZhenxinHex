-- 同一时刻只允许一个未完成批次。任务与输入同事务落库，不用内存标志作为发布依据。
CREATE TABLE IF NOT EXISTS auto_recalculations (
    task_id TEXT PRIMARY KEY,
    status TEXT NOT NULL CHECK(status IN ('queued','running','retrying','failed','published','cancelled')),
    created_at INTEGER NOT NULL, due_at INTEGER NOT NULL, input_revision INTEGER NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0, error TEXT,
    finished_at INTEGER, published_run TEXT REFERENCES rating_runs(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS one_auto_recalculation ON auto_recalculations((1)) WHERE finished_at IS NULL;
CREATE INDEX IF NOT EXISTS auto_completed ON auto_recalculations(finished_at DESC) WHERE status='published';

-- 只接管明确登记的变更。管理员覆盖原草稿时须撤回原授权，不得借用旧任务发布新内容。
CREATE TABLE IF NOT EXISTS auto_recalculation_items (
    task_id TEXT NOT NULL REFERENCES auto_recalculations(task_id),
    change_id INTEGER NOT NULL REFERENCES rating_change_sets(id),
    source TEXT NOT NULL, PRIMARY KEY(task_id, change_id)
);
CREATE INDEX IF NOT EXISTS auto_change_lookup ON auto_recalculation_items(change_id);
CREATE TRIGGER IF NOT EXISTS revoke_automatic_change BEFORE UPDATE OF change_json ON rating_change_sets
BEGIN
    DELETE FROM auto_recalculation_items WHERE change_id=OLD.id
      AND task_id IN (SELECT task_id FROM auto_recalculations WHERE finished_at IS NULL);
END;
CREATE VIEW IF NOT EXISTS automatic_changes AS
    SELECT c.id,c.change_key,c.change_json,i.task_id,i.source
    FROM auto_recalculations t JOIN auto_recalculation_items i USING(task_id)
    JOIN rating_change_sets c ON c.id=i.change_id
    WHERE t.finished_at IS NULL AND c.published_run IS NULL;

CREATE TABLE IF NOT EXISTS auto_recalculation_migrations (
    version INTEGER PRIMARY KEY, completed_at INTEGER NOT NULL
);
