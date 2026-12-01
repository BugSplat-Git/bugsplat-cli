/* A leaf function, which saves no frame record, and a caller. */
int leaf(int x) { return x * 2; }

int caller(int x) { return leaf(x) + 1; }
