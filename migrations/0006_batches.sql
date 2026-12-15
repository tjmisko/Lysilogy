-- Message Batches: a run sent in a batch records the batch's ID, so a later command
-- can collect the batch after the process that sent it has gone.
ALTER TABLE model_run ADD COLUMN batch_id TEXT;
CREATE INDEX model_run_batch ON model_run(batch_id) WHERE batch_id IS NOT NULL;
