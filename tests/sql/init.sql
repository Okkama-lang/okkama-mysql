-- Test schema and data for okkama-mysql. Loaded once into a fresh server by
-- scripts/mysql-up.sh (and by CI). The passwords are test-only placeholders
-- substituted from the environment; this file holds no secrets.
SET NAMES utf8mb4;
CREATE DATABASE IF NOT EXISTS okkama_test CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;

CREATE USER IF NOT EXISTS 'okkama'@'%' IDENTIFIED BY '@PASSWORD@';
GRANT ALL PRIVILEGES ON okkama_test.* TO 'okkama'@'%';
CREATE USER IF NOT EXISTS 'okkama_tls'@'%' IDENTIFIED BY '@PASSWORD@' REQUIRE SSL;
GRANT ALL PRIVILEGES ON okkama_test.* TO 'okkama_tls'@'%';
CREATE USER IF NOT EXISTS 'okkama_ro'@'%' IDENTIFIED BY '@PASSWORD@';
GRANT SELECT ON okkama_test.* TO 'okkama_ro'@'%';
FLUSH PRIVILEGES;

USE okkama_test;

CREATE TABLE people (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(100) NOT NULL UNIQUE,
    age INT NULL,
    balance DECIMAL(20, 4) NOT NULL DEFAULT 0
) ENGINE = InnoDB;

INSERT INTO people (name, age, balance) VALUES
    ('Ada', 36, 100.5000),
    ('Grace', 85, 250.0000),
    ('Linus', NULL, 0.0001);

-- One row with every type the driver maps, at its edges, and one all-NULL row.
CREATE TABLE kinds (
    id INT NOT NULL PRIMARY KEY,
    t_tiny TINYINT NULL,
    t_tiny_u TINYINT UNSIGNED NULL,
    t_bool BOOLEAN NULL,
    t_small SMALLINT NULL,
    t_medium MEDIUMINT NULL,
    t_int INT NULL,
    t_int_u INT UNSIGNED NULL,
    t_big BIGINT NULL,
    t_big_u BIGINT UNSIGNED NULL,
    t_decimal DECIMAL(65, 30) NULL,
    t_float FLOAT NULL,
    t_double DOUBLE NULL,
    t_bit BIT(12) NULL,
    t_char CHAR(4) NULL,
    t_varchar VARCHAR(64) NULL,
    t_text TEXT NULL,
    t_binary BINARY(4) NULL,
    t_varbinary VARBINARY(16) NULL,
    t_blob BLOB NULL,
    t_enum ENUM('red', 'green') NULL,
    t_set SET('a', 'b', 'c') NULL,
    t_json JSON NULL,
    t_date DATE NULL,
    t_time TIME(6) NULL,
    t_datetime DATETIME(6) NULL,
    t_timestamp TIMESTAMP(3) NULL,
    t_year YEAR NULL
) ENGINE = InnoDB;

INSERT INTO kinds VALUES (
    1,
    -128, 255, TRUE, -32768, -8388608, -2147483648, 4294967295,
    -9223372036854775808, 18446744073709551615,
    '-12345678901234567890123456789012345.123456789012345678901234567890',
    1.5, 2.718281828459045,
    b'101000000001',
    'abcd', 'Grüße, мир', 'long text',
    0x00FF10AB, 0xDEADBEEF, 0x000102,
    'green', 'a,c', '{"k": [1, 2.5, null]}',
    '2024-02-29', '-838:59:59.000000', '9999-12-31 23:59:59.999999', '2038-01-19 03:14:07.123',
    2155
);
INSERT INTO kinds (id) VALUES (2);
