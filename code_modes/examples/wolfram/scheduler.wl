score[c_, m_, p_] := (c + m)/2 - p (c - m)^2;
score[1, 0, 1/3] - score[9/10, 0, 1/3]

domain = 0 <= c <= 1 && 0 <= m <= 1;
safe = Reduce[p >= 0 && ForAll[{c, m}, domain,
  D[score[c, m, p], c] >= 0 && D[score[c, m, p], m] >= 0], p, Reals]

step = 1/10;
grid = Reduce[p >= 0 && ForAll[{c, m}, domain && c <= 1 - step,
  score[c + step, m, p] >= score[c, m, p]], p, Reals]

{safe, grid} /. p -> 13/50

score[1, 0, 13/50] - score[99/100, 0, 13/50]
