CREATE TABLE users (
  id INTEGER PRIMARY KEY,
  username TEXT NOT NULL UNIQUE COLLATE NOCASE,
  password_hash TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('admin','siswa'))
);
CREATE TABLE sessions (
  token TEXT PRIMARY KEY,
  user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  csrf TEXT NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE TABLE students (
  id INTEGER PRIMARY KEY,
  user_id INTEGER NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
  nis TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  class TEXT NOT NULL
);
CREATE TABLE questions (
  id INTEGER PRIMARY KEY,
  body TEXT NOT NULL,
  image_path TEXT,
  option_a TEXT NOT NULL, option_b TEXT NOT NULL, option_c TEXT NOT NULL,
  option_d TEXT NOT NULL, option_e TEXT NOT NULL,
  answer_key TEXT NOT NULL CHECK (answer_key IN ('A','B','C','D','E')),
  weight REAL NOT NULL CHECK (weight > 0)
);
CREATE TABLE exams (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  duration_minutes INTEGER NOT NULL CHECK (duration_minutes > 0),
  starts_at INTEGER NOT NULL,
  ends_at INTEGER NOT NULL,
  is_active INTEGER NOT NULL DEFAULT 0 CHECK (is_active IN (0,1)),
  CHECK (ends_at > starts_at)
);
CREATE TABLE exam_questions (
  exam_id INTEGER NOT NULL REFERENCES exams(id) ON DELETE CASCADE,
  question_id INTEGER NOT NULL REFERENCES questions(id) ON DELETE RESTRICT,
  position INTEGER NOT NULL,
  PRIMARY KEY (exam_id, question_id),
  UNIQUE (exam_id, position)
);
CREATE TABLE exam_attempts (
  id INTEGER PRIMARY KEY,
  exam_id INTEGER NOT NULL REFERENCES exams(id) ON DELETE RESTRICT,
  student_id INTEGER NOT NULL REFERENCES students(id) ON DELETE RESTRICT,
  started_at INTEGER NOT NULL,
  deadline_at INTEGER NOT NULL,
  finished_at INTEGER,
  correct_count INTEGER, wrong_count INTEGER, score REAL,
  UNIQUE (exam_id, student_id)
);
CREATE TABLE student_answers (
  attempt_id INTEGER NOT NULL REFERENCES exam_attempts(id) ON DELETE CASCADE,
  question_id INTEGER NOT NULL REFERENCES questions(id) ON DELETE RESTRICT,
  answer TEXT NOT NULL CHECK (answer IN ('A','B','C','D','E')),
  saved_at INTEGER NOT NULL,
  PRIMARY KEY (attempt_id, question_id)
);
CREATE INDEX idx_sessions_expiry ON sessions(expires_at);
CREATE INDEX idx_students_name ON students(name);
CREATE INDEX idx_attempts_student ON exam_attempts(student_id);
