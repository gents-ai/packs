---- MODULE MCDataTablesPagingUnfingerprinted ----
EXTENDS DataTablesPaging

\* Pages end on the byte limit (after rows 2, 3 and 5) and on the row limit
\* (the last three rows), and the result ends on a page's last row.
MCSizes == <<3, 1, 4, 1, 5, 1, 1, 1>>
====
