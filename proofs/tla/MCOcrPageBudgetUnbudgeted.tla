---- MODULE MCOcrPageBudgetUnbudgeted ----
EXTENDS OcrPageBudget

\* Bytes per page: one that is empty and two larger than a call.
PageSizes == <<2, 0, 5, 4, 1, 3>>
====
