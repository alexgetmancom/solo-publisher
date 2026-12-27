-- NULL keeps the already published opening followed by the original.
-- New editions carry the checked text and the author's remapped entities.
ALTER TABLE site_intros ADD COLUMN body_json TEXT
  CHECK (body_json IS NULL OR (
    lead = '' AND json_valid(body_json)
    AND json_type(body_json, '$.text') IS 'text'
    AND length(json_extract(body_json, '$.text')) BETWEEN 10 AND 20000
    AND json_type(body_json, '$.entities') IS 'array'
  ));
--> statement-breakpoint
CREATE TRIGGER post_locales_invalidate_site_body_links
AFTER UPDATE OF entities_json ON post_locales
WHEN OLD.entities_json IS NOT NEW.entities_json
BEGIN
  DELETE FROM site_intros WHERE draft_id = OLD.draft_id AND locale = OLD.locale AND body_json IS NOT NULL;
END;
