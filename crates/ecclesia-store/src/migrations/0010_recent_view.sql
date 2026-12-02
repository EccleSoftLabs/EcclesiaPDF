-- Remembered per-document view state (SavedView JSON: page, scroll anchor, zoom, layout, rotation).
ALTER TABLE recent ADD COLUMN view TEXT;
