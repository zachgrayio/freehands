-- Paste the entire file into one SQL notebook cell (Ctrl+Enter).
-- Expect 10,003 rows, 1,668 pages, and id 10003 alone on the last page.
-- Sort amount twice: 100020 comes first; nulls stay last.
-- CSV should include all 10,003 records. Check commas, quotes and line breaks.
-- Next cell: SELECT count(*), max(id) FROM demo_orders;  -- 10003, 10003
-- To test live syntax diagnostics, type SELECT * FROM demo_orders WHERE )

SET VARIABLE scale_factor = 10;
CREATE OR REPLACE TEMP MACRO scaled(n) AS n * getvariable('scale_factor');
CREATE OR REPLACE TEMP TABLE demo_orders AS
SELECT i AS id,
       CASE WHEN i % 7 <> 0 THEN scaled(i) END AS amount,
       CASE i % 6
           WHEN 0 THEN NULL
           WHEN 1 THEN 'Paris, France'
           WHEN 2 THEN 'He said "hello"'
           WHEN 3 THEN '東京'
           WHEN 4 THEN 'first line' || chr(10) || 'second line'
           ELSE 'NULL'
       END AS note
FROM range(1, 10004) AS orders(i);

SELECT * FROM demo_orders ORDER BY id;
