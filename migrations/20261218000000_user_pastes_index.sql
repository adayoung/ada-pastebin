-- Speeds up the "My Pastes" page: list_for_user filters on user_id and orders
-- by date, and counts a user's pastes on every page view.
CREATE INDEX IF NOT EXISTS user_date_index ON "pastebin" ("user_id", "date" DESC);
