# HRIR sets

The impulse responses BigSound plays on headphones to put two speakers in
front of you come from the [SADIE II database](https://www.york.ac.uk/sadie-project/database.html),
measured by the AudioLab of the Department of Electronic Engineering at the
University of York and published under the Apache License 2.0 (Zenodo
record [12092466](https://doi.org/10.5281/zenodo.12092466)).

- `sadie-d1-*.wav`: subject D1, the Neumann KU100 dummy head.
- `sadie-d2-*.wav`: subject D2, the KEMAR dummy head.

Each file is one speaker angle (`az`, 15° to 90°) and height (`el`, -15° to
30°) in one voicing, `natural`, `intense` or `separated`: four channels at
48 kHz, the paths from the left and right speakers to each ear.
`scripts/make-hrir.py` builds them from the two SOFA files of the database;
[NOTICE](NOTICE) says what it changes, and [LICENSE](LICENSE) is the
database's license.

Thanks to Cal Armstrong, Lewis Thresh, Damian Murphy and Gavin Kearney, and
to everyone at the University of York who measured and shared SADIE II, the
heads BigSound's virtual speakers are heard through:

C. Armstrong, L. Thresh, D. Murphy and G. Kearney, "A Perceptual Evaluation
of Individual and Non-Individual HRTFs: A Case Study of the SADIE II
Database", Applied Sciences 8(11), 2029, 2018.
<https://doi.org/10.3390/app8112029>
