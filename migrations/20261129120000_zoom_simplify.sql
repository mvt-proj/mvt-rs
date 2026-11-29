ALTER TABLE layers RENAME COLUMN zmax_do_not_simplify TO zoom_full_detail;
ALTER TABLE layers ADD COLUMN zoom_simplify INTEGER;
ALTER TABLE layers ADD COLUMN simplify_tolerance REAL;
