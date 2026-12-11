-- The `shop` database of MySQL and MariaDB: the same shop as the PostgreSQL
-- one (dev/postgres), in what both servers write. The live tests make their
-- own tables (c, o, se_people…), none of these.

SET NAMES utf8mb4;

-- Numbers from 1 to 10 000, to make the rows from (dropped at the end).
CREATE TABLE seed_digits (d INT);
INSERT INTO seed_digits VALUES (0), (1), (2), (3), (4), (5), (6), (7), (8), (9);
CREATE TABLE seed_numbers (i INT PRIMARY KEY);
INSERT INTO seed_numbers
SELECT 1 + a.d + 10 * b.d + 100 * c.d + 1000 * e.d
FROM seed_digits a, seed_digits b, seed_digits c, seed_digits e;

CREATE TABLE customers (
    id         INT AUTO_INCREMENT PRIMARY KEY,
    name       VARCHAR(80) NOT NULL,
    email      VARCHAR(120) UNIQUE,
    city       VARCHAR(60),
    country    CHAR(2) DEFAULT 'FR',
    birth_date DATE,
    vip        BOOLEAN NOT NULL DEFAULT FALSE COMMENT 'Sees the sales first',
    balance    DECIMAL(10, 2) DEFAULT 0,
    score      DECIMAL(6, 2),
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    notes      TEXT,
    CONSTRAINT email_has_at CHECK (email LIKE '%_@_%')
) COMMENT = 'Who buys';

INSERT INTO customers (name, email, city, country, birth_date, vip, balance, score, created_at, notes)
SELECT
    CONCAT(ELT(1 + i % 10, 'Alice', 'Bruno', 'Chloé', 'David', 'Élodie', 'Farid', 'Gaëlle', 'Hugo', 'Inès', 'Jules'),
           ' ', ELT(1 + i % 11, 'Martin', 'Bernard', 'Dubois', 'Thomas', 'Robert', 'Richard', 'Petit', 'Durand',
                    'Leroy', 'Moreau', 'Simon')),
    CONCAT('client', i, '@example.com'),
    ELT(1 + i % 9, 'Paris', 'Lyon', 'Marseille', 'Nantes', 'Lille', 'Bordeaux', 'Saint-Denis', 'Bruxelles', 'Genève'),
    ELT(1 + i % 6, 'FR', 'FR', 'FR', 'BE', 'CH', 'RE'),
    DATE_ADD('1950-01-01', INTERVAL (i * 37) % 20000 DAY),
    i % 13 = 0,
    ROUND(((i * 7919) % 100000) / 100.0 - 200, 2),
    CASE WHEN i % 17 <> 0 THEN ROUND(((i * 37) % 1000) / 10.0, 2) END,
    DATE_ADD('2024-01-01 09:00:00', INTERVAL i * 433 MINUTE),
    CASE WHEN i % 50 = 0 THEN CONCAT('Called on ', i % 28 + 1, ' March\nWants an invoice') END
FROM seed_numbers WHERE i <= 1200 ORDER BY i;

CREATE TABLE products (
    id      INT AUTO_INCREMENT PRIMARY KEY,
    sku     VARCHAR(20) NOT NULL UNIQUE,
    name    VARCHAR(80) NOT NULL,
    price   DECIMAL(8, 2) NOT NULL CHECK (price >= 0),
    stock   INT NOT NULL DEFAULT 0,
    tags    SET('eco', 'new', 'sale', 'gift', 'red', 'blue', 'black'),
    details JSON,
    picture BLOB,
    active  BOOLEAN NOT NULL DEFAULT TRUE
);
INSERT INTO products (sku, name, price, stock, tags, details)
SELECT
    CONCAT('SKU-', LPAD(i, 4, '0')),
    CONCAT(ELT(1 + i % 8, 'Mug', 'T-shirt', 'Carnet', 'Stylo', 'Sac', 'Casquette', 'Poster', 'Gourde'), ' n°', i),
    3 + (i * 17) % 90 + 0.99,
    (i * 31) % 250,
    CONCAT(ELT(1 + i % 4, 'eco', 'new', 'sale', 'gift'), ',', ELT(1 + i % 3, 'red', 'blue', 'black')),
    JSON_OBJECT('weight_g', 50 + i % 900, 'size', ELT(1 + i % 4, 'S', 'M', 'L', 'XL'), 'made_in', 'FR')
FROM seed_numbers WHERE i <= 60 ORDER BY i;
-- A picture, for the hex dump that shows it: a red dot, 1 × 1 PNG.
UPDATE products SET picture = UNHEX(CONCAT(
    '89504e470d0a1a0a0000000d4948445200000001000000010806000000',
    '1f15c4890000000d49444154789c63f8cfc0f01f0005000201a5e0b3d30000000049454e44ae426082'))
WHERE id <= 3;

CREATE TABLE orders (
    id          BIGINT AUTO_INCREMENT PRIMARY KEY,
    customer_id INT NOT NULL,
    status      ENUM('new', 'paid', 'shipped', 'cancelled') NOT NULL DEFAULT 'new',
    ordered_at  DATETIME NOT NULL,
    shipped_on  DATE,
    total       DECIMAL(10, 2) NOT NULL DEFAULT 0,
    reference   CHAR(36) NOT NULL,
    CONSTRAINT orders_customer_fk FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE,
    INDEX orders_status_date (status, ordered_at)
);
INSERT INTO orders (customer_id, status, ordered_at, shipped_on, reference)
SELECT
    1 + (i * 7) % 1200,
    ELT(1 + i % 5, 'new', 'paid', 'shipped', 'shipped', 'cancelled'),
    DATE_ADD('2025-01-01 10:00:00', INTERVAL i * 200 MINUTE),
    CASE WHEN i % 5 IN (2, 3) THEN DATE_ADD('2025-01-03', INTERVAL i DIV 7 DAY) END,
    UUID()
FROM seed_numbers WHERE i <= 3000 ORDER BY i;

CREATE TABLE order_lines (
    order_id   BIGINT NOT NULL,
    line       SMALLINT NOT NULL,
    product_id INT NOT NULL,
    quantity   INT NOT NULL CHECK (quantity > 0),
    unit_price DECIMAL(8, 2) NOT NULL,
    PRIMARY KEY (order_id, line),
    CONSTRAINT lines_order_fk FOREIGN KEY (order_id) REFERENCES orders (id) ON DELETE CASCADE,
    CONSTRAINT lines_product_fk FOREIGN KEY (product_id) REFERENCES products (id)
);
INSERT INTO order_lines
SELECT o.id, l.i, 1 + (o.id * 13 + l.i * 5) % 60, 1 + (o.id + l.i) % 4, p.price
FROM orders o
JOIN seed_numbers l ON l.i <= 1 + o.id % 3
JOIN products p ON p.id = 1 + (o.id * 13 + l.i * 5) % 60;

UPDATE orders o
JOIN (SELECT order_id, SUM(quantity * unit_price) AS total FROM order_lines GROUP BY order_id) s
  ON s.order_id = o.id
SET o.total = s.total;

-- What a customer keeps aside: a second table that points at customers.
CREATE TABLE items (
    id          INT AUTO_INCREMENT PRIMARY KEY,
    customer_id INT NOT NULL,
    product_id  INT,
    added_on    DATE NOT NULL,
    CONSTRAINT items_customer_fk FOREIGN KEY (customer_id) REFERENCES customers (id),
    CONSTRAINT items_product_fk FOREIGN KEY (product_id) REFERENCES products (id) ON DELETE SET NULL
);
INSERT INTO items (customer_id, product_id, added_on)
SELECT 1 + (i * 11) % 1200, 1 + i % 60, DATE_ADD('2026-10-01', INTERVAL i % 60 DAY)
FROM seed_numbers WHERE i <= 150 ORDER BY i;

-- Every kind of value, for the grid, the form and the exports.
CREATE TABLE all_types (
    id          INT AUTO_INCREMENT PRIMARY KEY,
    tiny        TINYINT,
    small       SMALLINT,
    big         BIGINT,
    unsigned_n  BIGINT UNSIGNED,
    real_number FLOAT,
    double_num  DOUBLE,
    exact       DECIMAL(20, 6),
    flag        BOOLEAN,
    bits        BIT(8),
    label       VARCHAR(40),
    fixed       CHAR(5),
    long_text   TEXT,
    day         DATE,
    moment      TIME(3),
    stamp       DATETIME(6),
    stamp_auto  TIMESTAMP NULL,
    year_n      YEAR,
    choice      ENUM('one', 'two', 'three'),
    several     SET('a', 'b', 'c'),
    data        JSON,
    raw         VARBINARY(16),
    blob_data   BLOB
);
INSERT INTO all_types (tiny, small, big, unsigned_n, real_number, double_num, exact, flag, bits, label, fixed,
    long_text, day, moment, stamp, stamp_auto, year_n, choice, several, data, raw, blob_data)
VALUES
    (127, 1, 9007199254740993, 18446744073709551615, 3.14, 2.718281828459045, 12345678901234.123456, TRUE,
     b'10100101', 'Première', 'abc', REPEAT('Un texte long. ', 40), '2026-12-25', '08:30:00.250',
     '2026-01-01 00:00:00.123456', '2026-06-21 12:00:00', 2026, 'two', 'a,c',
     '{"list": [1, 2, 3], "nested": {"ok": true}}', UNHEX('DEADBEEF'), UNHEX('00FF')),
    (-128, -32768, -1, 0, -0.5, 1e300, -0.000001, FALSE, b'0', 'Ligne avec ''quote'' et "guillemets"', '',
     'deux\nlignes\tet une tabulation', '1000-01-01', '-838:59:59', '1970-01-01 00:00:00', NULL, 1901,
     'one', '', '[]', '', ''),
    (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 'Tout à NULL', NULL, NULL, NULL, NULL, NULL, NULL,
     NULL, NULL, NULL, NULL, NULL, NULL);

CREATE VIEW customer_totals AS
SELECT c.id, c.name, c.city, COUNT(o.id) AS orders, COALESCE(SUM(o.total), 0) AS spent
FROM customers c LEFT JOIN orders o ON o.customer_id = c.id AND o.status <> 'cancelled'
GROUP BY c.id, c.name, c.city;

-- A table without a primary key: its rows are changed by their place.
CREATE TABLE audit_log (
    at      DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
    who     VARCHAR(40),
    action  VARCHAR(40),
    payload JSON
);
INSERT INTO audit_log (at, who, action, payload)
SELECT DATE_ADD('2026-11-01', INTERVAL i HOUR), 'dev', ELT(1 + i % 3, 'login', 'export', 'update'),
       JSON_OBJECT('n', i)
FROM seed_numbers WHERE i <= 40 ORDER BY i;

DROP TABLE seed_digits, seed_numbers;

DELIMITER //
CREATE FUNCTION order_total(p_order BIGINT) RETURNS DECIMAL(10, 2)
READS SQL DATA
BEGIN
    RETURN (SELECT COALESCE(SUM(quantity * unit_price), 0) FROM order_lines WHERE order_id = p_order);
END //

CREATE PROCEDURE customers_of(IN p_city VARCHAR(60))
READS SQL DATA
BEGIN
    SELECT id, name, email FROM customers WHERE city = p_city ORDER BY name;
END //

CREATE TRIGGER orders_paid AFTER UPDATE ON orders
FOR EACH ROW
BEGIN
    IF NEW.status = 'paid' AND NOT (OLD.status <=> 'paid') THEN
        UPDATE customers SET balance = balance - NEW.total WHERE id = NEW.customer_id;
    END IF;
END //
DELIMITER ;

-- Names that need quoting, in another database (a schema of MySQL).
CREATE DATABASE sales;
CREATE TABLE sales.`Order Items` (
    `Item ID` INT AUTO_INCREMENT PRIMARY KEY,
    `Label`   VARCHAR(80) NOT NULL,
    `Unit €`  DECIMAL(6, 2),
    `select`  BOOLEAN DEFAULT FALSE
);
INSERT INTO sales.`Order Items` (`Label`, `Unit €`) VALUES ('Remise d''été', 5.00), ('Emballage cadeau', 2.50);
CREATE TABLE sales.regions (
    code   VARCHAR(10) PRIMARY KEY,
    name   VARCHAR(60) NOT NULL,
    parent VARCHAR(10),
    CONSTRAINT regions_parent_fk FOREIGN KEY (parent) REFERENCES sales.regions (code)
);
INSERT INTO sales.regions VALUES ('EU', 'Europe', NULL), ('FR', 'France', 'EU'), ('IDF', 'Île-de-France', 'FR'),
    ('BE', 'Belgique', 'EU'), ('RE', 'La Réunion', 'FR');

-- A second copy of customers, a little different, to compare two schemas.
CREATE DATABASE staging;
CREATE TABLE staging.customers LIKE customers;
ALTER TABLE staging.customers ADD COLUMN phone VARCHAR(20), DROP COLUMN notes;

-- Another database, empty, so that the tree lists more than one.
CREATE DATABASE archive;

-- A user that only reads, for the roles and privileges.
CREATE USER 'reader'@'%' IDENTIFIED BY 'reader';
GRANT SELECT ON shop.* TO 'reader'@'%';
GRANT SELECT ON sales.* TO 'reader'@'%';
-- The user of the compose file may do everything, on every database.
GRANT ALL PRIVILEGES ON *.* TO 'dev'@'%' WITH GRANT OPTION;

ANALYZE TABLE customers, products, orders, order_lines, items, all_types, audit_log;
