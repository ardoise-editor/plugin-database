-- The `shop` database: what the live tests expect (1 200 customers, a
-- `sales` schema whose first table is "Order Items" with 2 rows), and enough
-- else to try each part of the plugin.

CREATE EXTENSION IF NOT EXISTS pgcrypto;

CREATE TYPE public.status AS ENUM ('new', 'paid', 'shipped', 'cancelled');
CREATE DOMAIN public.email AS text CHECK (VALUE ~ '^[^@\s]+@[^@\s]+$');

CREATE TABLE public.customers (
    id         serial PRIMARY KEY,
    name       text NOT NULL,
    email      email UNIQUE,
    city       text,
    country    char(2) DEFAULT 'FR',
    birth_date date,
    vip        boolean NOT NULL DEFAULT false,
    balance    numeric(10, 2) DEFAULT 0,
    score      numeric(6, 2),
    created_at timestamptz NOT NULL DEFAULT now(),
    notes      text
);
COMMENT ON TABLE public.customers IS 'Who buys';
COMMENT ON COLUMN public.customers.vip IS 'Sees the sales first';

INSERT INTO public.customers (name, email, city, country, birth_date, vip, balance, score, created_at, notes)
SELECT
    (ARRAY['Alice', 'Bruno', 'Chloé', 'David', 'Élodie', 'Farid', 'Gaëlle', 'Hugo', 'Inès', 'Jules'])[1 + i % 10]
        || ' ' || (ARRAY['Martin', 'Bernard', 'Dubois', 'Thomas', 'Robert', 'Richard', 'Petit', 'Durand', 'Leroy', 'Moreau', 'Simon'])[1 + i % 11],
    'client' || i || '@example.com',
    (ARRAY['Paris', 'Lyon', 'Marseille', 'Nantes', 'Lille', 'Bordeaux', 'Saint-Denis', 'Bruxelles', 'Genève'])[1 + i % 9],
    (ARRAY['FR', 'FR', 'FR', 'BE', 'CH', 'RE'])[1 + i % 6],
    date '1950-01-01' + (i * 37 % 20000),
    i % 13 = 0,
    round(((i * 7919) % 100000) / 100.0 - 200, 2),
    CASE WHEN i % 17 <> 0 THEN round(((i * 37) % 1000) / 10.0, 2) END,
    timestamptz '2024-01-01 09:00+01' + i * interval '7 hours 13 minutes',
    CASE WHEN i % 50 = 0 THEN 'Called on ' || i % 28 + 1 || ' March' || E'\nWants an invoice' END
FROM generate_series(1, 1200) AS i;

CREATE TABLE public.products (
    id       serial PRIMARY KEY,
    sku      text NOT NULL UNIQUE,
    name     text NOT NULL,
    price    numeric(8, 2) NOT NULL CHECK (price >= 0),
    stock    integer NOT NULL DEFAULT 0,
    tags     text[],
    details  jsonb,
    picture  bytea,
    active   boolean NOT NULL DEFAULT true
);
INSERT INTO public.products (sku, name, price, stock, tags, details)
SELECT
    'SKU-' || lpad(i::text, 4, '0'),
    (ARRAY['Mug', 'T-shirt', 'Carnet', 'Stylo', 'Sac', 'Casquette', 'Poster', 'Gourde'])[1 + i % 8] || ' n°' || i,
    round((3 + (i * 17) % 90)::numeric + 0.99, 2),
    (i * 31) % 250,
    ARRAY[(ARRAY['eco', 'new', 'sale', 'gift'])[1 + i % 4], (ARRAY['red', 'blue', 'black'])[1 + i % 3]],
    jsonb_build_object('weight_g', 50 + i % 900, 'size', (ARRAY['S', 'M', 'L', 'XL'])[1 + i % 4], 'made_in', 'FR')
FROM generate_series(1, 60) AS i;
-- A picture, for the hex dump that shows it: a red dot, 1 × 1 PNG.
UPDATE public.products SET picture = decode(
    '89504e470d0a1a0a0000000d4948445200000001000000010806000000'
    || '1f15c4890000000d49444154789c63f8cfc0f01f0005000201a5e0b3d30000000049454e44ae426082', 'hex')
WHERE id <= 3;

CREATE TABLE public.orders (
    id          bigserial PRIMARY KEY,
    customer_id integer NOT NULL REFERENCES public.customers (id) ON DELETE CASCADE,
    status      status NOT NULL DEFAULT 'new',
    ordered_at  timestamptz NOT NULL,
    shipped_on  date,
    total       numeric(10, 2) NOT NULL DEFAULT 0,
    reference   uuid NOT NULL DEFAULT gen_random_uuid()
);
CREATE INDEX orders_customer ON public.orders (customer_id);
CREATE INDEX orders_status_date ON public.orders (status, ordered_at DESC);

INSERT INTO public.orders (customer_id, status, ordered_at, shipped_on)
SELECT
    1 + (i * 7) % 1200,
    (ARRAY['new', 'paid', 'shipped', 'shipped', 'cancelled']::status[])[1 + i % 5],
    timestamptz '2025-01-01 10:00+01' + i * interval '3 hours 20 minutes',
    CASE WHEN i % 5 IN (2, 3) THEN date '2025-01-03' + i / 7 END
FROM generate_series(1, 3000) AS i;

CREATE TABLE public.order_lines (
    order_id   bigint NOT NULL REFERENCES public.orders (id) ON DELETE CASCADE,
    line       smallint NOT NULL,
    product_id integer NOT NULL REFERENCES public.products (id),
    quantity   integer NOT NULL CHECK (quantity > 0),
    unit_price numeric(8, 2) NOT NULL,
    PRIMARY KEY (order_id, line)
);
INSERT INTO public.order_lines
SELECT o.id, l, 1 + (o.id * 13 + l * 5) % 60, 1 + (o.id + l) % 4, p.price
FROM public.orders o
CROSS JOIN generate_series(1, 1 + (SELECT 0) + 2) AS l
JOIN public.products p ON p.id = 1 + (o.id * 13 + l * 5) % 60
WHERE l <= 1 + o.id % 3;

UPDATE public.orders o SET total = s.total
FROM (SELECT order_id, sum(quantity * unit_price) AS total FROM public.order_lines GROUP BY order_id) s
WHERE s.order_id = o.id;

-- What a customer keeps aside: a second table that points at customers.
CREATE TABLE public.items (
    id          serial PRIMARY KEY,
    customer_id integer NOT NULL REFERENCES public.customers (id),
    product_id  integer REFERENCES public.products (id) ON DELETE SET NULL,
    added_on    date NOT NULL DEFAULT current_date
);
INSERT INTO public.items (customer_id, product_id, added_on)
SELECT 1 + (i * 11) % 1200, 1 + i % 60, date '2026-10-01' + i % 60 FROM generate_series(1, 150) AS i;

-- Every kind of value, for the grid, the form and the exports.
CREATE TABLE public.all_types (
    id          integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    small       smallint,
    big         bigint,
    real_number real,
    double_num  double precision,
    money_value money,
    flag        boolean,
    label       varchar(40),
    long_text   text,
    day         date,
    moment      time,
    stamp       timestamp,
    stamp_tz    timestamptz,
    duration    interval,
    ident       uuid,
    data        json,
    data_b      jsonb,
    numbers     integer[],
    address     inet,
    network     cidr,
    mac         macaddr,
    spot        point,
    period      daterange,
    raw         bytea,
    bits        bit varying(16),
    doc         xml
);
INSERT INTO public.all_types (small, big, real_number, double_num, money_value, flag, label, long_text, day, moment,
    stamp, stamp_tz, duration, ident, data, data_b, numbers, address, network, mac, spot, period, raw, bits, doc)
VALUES
    (1, 9007199254740993, 3.14, 2.718281828459045, 12.5, true, 'Première', repeat('Un texte long. ', 40),
     '2026-12-25', '08:30', '2026-01-01 00:00', '2026-06-21 12:00+02', '1 day 2 hours', gen_random_uuid(),
     '{"a": 1}', '{"list": [1, 2, 3], "nested": {"ok": true}}', '{1,2,3}', '192.168.1.10', '10.0.0.0/8',
     '08:00:2b:01:02:03', '(1.5,2.5)', '[2026-01-01,2026-02-01)', '\xdeadbeef', B'1010', '<p>Bonjour</p>'),
    (-32768, -1, 'NaN', 'Infinity', -0.01, false, 'Ligne avec ''quote'' et "guillemets"', E'deux\nlignes\tet une tabulation',
     '0001-01-01', '23:59:59.999', '1970-01-01', '1999-12-31 23:59:59+00', '-3 months', NULL,
     '[]', '{}', '{}', '::1', '2001:db8::/32', NULL, NULL, 'empty', '', NULL, NULL),
    (NULL, NULL, NULL, NULL, NULL, NULL, 'Tout à NULL', NULL, NULL, NULL, NULL, NULL, NULL, NULL,
     NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);

CREATE VIEW public.customer_totals AS
SELECT c.id, c.name, c.city, count(o.id) AS orders, coalesce(sum(o.total), 0) AS spent
FROM public.customers c LEFT JOIN public.orders o ON o.customer_id = c.id AND o.status <> 'cancelled'
GROUP BY c.id;

CREATE MATERIALIZED VIEW public.monthly_sales AS
SELECT date_trunc('month', ordered_at)::date AS month, count(*) AS orders, sum(total) AS total
FROM public.orders WHERE status <> 'cancelled' GROUP BY 1 ORDER BY 1;

CREATE FUNCTION public.order_total(p_order bigint) RETURNS numeric
LANGUAGE sql STABLE AS $$
    SELECT coalesce(sum(quantity * unit_price), 0) FROM public.order_lines WHERE order_id = p_order
$$;

CREATE FUNCTION public.touch_balance() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status = 'paid' AND OLD.status IS DISTINCT FROM 'paid' THEN
        UPDATE public.customers SET balance = balance - NEW.total WHERE id = NEW.customer_id;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER orders_paid AFTER UPDATE OF status ON public.orders
FOR EACH ROW EXECUTE FUNCTION public.touch_balance();

CREATE SEQUENCE public.invoice_number START 1000 INCREMENT 10;

-- A table without a primary key: read only in the grid.
CREATE TABLE public.audit_log (
    at      timestamptz NOT NULL DEFAULT now(),
    who     text,
    action  text,
    payload jsonb
);
INSERT INTO public.audit_log (at, who, action, payload)
SELECT timestamptz '2026-11-01' + i * interval '1 hour', 'dev', (ARRAY['login', 'export', 'update'])[1 + i % 3],
       jsonb_build_object('n', i)
FROM generate_series(1, 40) AS i;

-- Names that need quoting.
CREATE SCHEMA sales;
CREATE TABLE sales."Order Items" (
    "Item ID"  serial PRIMARY KEY,
    "Label"    text NOT NULL,
    "Unit €"   numeric(6, 2),
    "select"   boolean DEFAULT false
);
INSERT INTO sales."Order Items" ("Label", "Unit €") VALUES ('Remise d''été', 5.00), ('Emballage cadeau', 2.50);
CREATE TABLE sales.regions (
    code   text PRIMARY KEY,
    name   text NOT NULL,
    parent text REFERENCES sales.regions (code)
);
INSERT INTO sales.regions VALUES ('EU', 'Europe', NULL), ('FR', 'France', 'EU'), ('IDF', 'Île-de-France', 'FR'),
    ('BE', 'Belgique', 'EU'), ('RE', 'La Réunion', 'FR');

-- A second schema for the comparison of two schemas.
CREATE SCHEMA staging;
CREATE TABLE staging.customers (LIKE public.customers INCLUDING ALL);
ALTER TABLE staging.customers ADD COLUMN phone text, DROP COLUMN notes;

-- A role that only reads, for the roles and privileges.
CREATE ROLE reader LOGIN PASSWORD 'reader';
GRANT USAGE ON SCHEMA public, sales TO reader;
GRANT SELECT ON ALL TABLES IN SCHEMA public, sales TO reader;

ANALYZE;

-- Another database, empty, so that the tree lists more than one.
CREATE DATABASE archive;
