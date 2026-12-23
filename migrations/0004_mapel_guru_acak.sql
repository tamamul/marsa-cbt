CREATE TABLE subjects (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE COLLATE NOCASE
);
ALTER TABLE questions ADD COLUMN subject_id INTEGER REFERENCES subjects(id);
CREATE INDEX idx_questions_subject ON questions(subject_id);
-- Akun guru = users.role 'admin' yang punya baris di sini (hak aksesnya dibatasi).
CREATE TABLE teachers (
  user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE
);
CREATE TABLE teacher_subjects (
  user_id INTEGER NOT NULL REFERENCES teachers(user_id) ON DELETE CASCADE,
  subject_id INTEGER NOT NULL REFERENCES subjects(id) ON DELETE CASCADE,
  PRIMARY KEY (user_id, subject_id)
);
CREATE TABLE exam_shuffle (
  exam_id INTEGER PRIMARY KEY REFERENCES exams(id) ON DELETE CASCADE
);
CREATE TABLE violations (
  id INTEGER PRIMARY KEY,
  attempt_id INTEGER NOT NULL REFERENCES exam_attempts(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  at INTEGER NOT NULL
);
CREATE INDEX idx_violations_attempt ON violations(attempt_id);
