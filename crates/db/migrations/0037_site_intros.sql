CREATE TABLE site_intros (
  draft_id INTEGER NOT NULL,
  locale TEXT NOT NULL CHECK (locale IN ('ru', 'en')),
  title TEXT NOT NULL CHECK (length(title) BETWEEN 10 AND 70),
  lead TEXT NOT NULL CHECK (lead = '' OR length(lead) BETWEEN 80 AND 160),
  PRIMARY KEY (draft_id, locale),
  UNIQUE (locale, title COLLATE NOCASE),
  FOREIGN KEY (draft_id, locale) REFERENCES post_locales (draft_id, locale) ON DELETE CASCADE
);
--> statement-breakpoint
CREATE TRIGGER post_locales_invalidate_site_intro
AFTER UPDATE OF source_text, approved_text, html, seo_title, site_enabled, published_at ON post_locales
WHEN coalesce(OLD.approved_text, OLD.source_text) IS NOT coalesce(NEW.approved_text, NEW.source_text)
  OR OLD.html IS NOT NEW.html OR OLD.seo_title IS NOT NEW.seo_title
  OR OLD.site_enabled IS NOT NEW.site_enabled OR OLD.published_at IS NOT NEW.published_at
BEGIN
  DELETE FROM site_intros WHERE draft_id = OLD.draft_id AND locale = OLD.locale;
END;
--> statement-breakpoint
CREATE TRIGGER site_intro_content_updated
AFTER INSERT ON site_intros
BEGIN
  UPDATE post_locales SET site_updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
  WHERE draft_id = NEW.draft_id AND locale = NEW.locale
    AND site_enabled = 1 AND julianday(published_at) <= julianday('now');
END;
