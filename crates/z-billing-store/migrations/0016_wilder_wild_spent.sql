-- Private run accounting. Deliberately excluded from the history wire response.
ALTER TABLE wilder_packs_autobuy_runs ADD COLUMN wild_spent numeric(18,2);
