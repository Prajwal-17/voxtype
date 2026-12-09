CREATE TABLE `dictation_change` (
	`sequence` integer PRIMARY KEY AUTOINCREMENT NOT NULL,
	`user_id` text NOT NULL,
	`dictation_id` text NOT NULL,
	FOREIGN KEY (`user_id`) REFERENCES `user`(`id`) ON UPDATE no action ON DELETE cascade
);
--> statement-breakpoint
CREATE INDEX `dictation_change_user_sequence_idx` ON `dictation_change` (`user_id`,`sequence`);
--> statement-breakpoint
INSERT INTO `dictation_change` (`user_id`, `dictation_id`)
SELECT `user_id`, `id` FROM `dictation`;
--> statement-breakpoint
CREATE TRIGGER `dictation_change_insert` AFTER INSERT ON `dictation`
BEGIN
  INSERT INTO `dictation_change` (`user_id`, `dictation_id`) VALUES (NEW.`user_id`, NEW.`id`);
END;
--> statement-breakpoint
CREATE TRIGGER `dictation_change_update` AFTER UPDATE ON `dictation`
WHEN OLD.`text` IS NOT NEW.`text`
  OR OLD.`original_text` IS NOT NEW.`original_text`
  OR OLD.`created_at` IS NOT NEW.`created_at`
  OR OLD.`duration_ms` IS NOT NEW.`duration_ms`
  OR OLD.`word_count` IS NOT NEW.`word_count`
  OR OLD.`source` IS NOT NEW.`source`
BEGIN
  INSERT INTO `dictation_change` (`user_id`, `dictation_id`) VALUES (NEW.`user_id`, NEW.`id`);
END;
--> statement-breakpoint
CREATE TRIGGER `dictation_change_delete` AFTER DELETE ON `dictation`
WHEN EXISTS (SELECT 1 FROM `user` WHERE `id` = OLD.`user_id`)
BEGIN
  INSERT INTO `dictation_change` (`user_id`, `dictation_id`) VALUES (OLD.`user_id`, OLD.`id`);
END;
