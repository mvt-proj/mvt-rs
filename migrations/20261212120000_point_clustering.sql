ALTER TABLE layers ADD COLUMN point_clustering INTEGER NOT NULL DEFAULT 0;
ALTER TABLE layers ADD COLUMN point_cluster_radius INTEGER;
ALTER TABLE layers ADD COLUMN point_cluster_min_points INTEGER;
ALTER TABLE layers ADD COLUMN point_cluster_max_zoom INTEGER;
