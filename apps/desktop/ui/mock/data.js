// GaLa-AI Vorführmodus – Beispieldaten und Abbildung auf die DTOs.
//
// Alle Firmen, Personen, Adressen und Nummern sind frei erfunden. Datumswerte hängen an „heute“,
// damit überfällig/heute/demnächst immer stimmt. Die interne Ablage (`GalaMock.db`) entspricht
// grob den Datenbankzeilen; die Funktionen in `GalaMock.dto` bauen daraus exakt die DTOs aus
// crates/api-types/src/client.rs und crates/lv-model (serde-Namen, Enums klein geschrieben,
// Decimal als Text wie bei rust_decimal, DateTime als RFC 3339, NaiveDate als JJJJ-MM-TT).
(function () {
  "use strict";
  const M = window.GalaMock;

  // --- Zufall (fester Startwert: jeder Seitenaufruf zeigt dieselben Daten) ---------------

  let seed = 20261204;
  M.rnd = () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const between = (a, b) => a + M.rnd() * (b - a);
  const pick = (arr) => arr[Math.floor(M.rnd() * arr.length)];

  M.uuid = () => {
    const h = () => Math.floor(M.rnd() * 16).toString(16);
    const s = (n) => Array.from({ length: n }, h).join("");
    return `${s(8)}-${s(4)}-4${s(3)}-${"89ab"[Math.floor(M.rnd() * 4)]}${s(3)}-${s(12)}`;
  };

  // --- Datum -------------------------------------------------------------------------------

  const pad = (n) => String(n).padStart(2, "0");
  /** Lokales Datum in `n` Tagen als NaiveDate (JJJJ-MM-TT). */
  M.dateIn = (n) => {
    const d = new Date();
    d.setDate(d.getDate() + n);
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  };
  M.today = () => M.dateIn(0);
  /** Zeitpunkt vor `n` Tagen (negativ: in der Zukunft) um `hour` Uhr Ortszeit, RFC 3339. */
  M.daysAgo = (n, hour = 10, minute = 0) => {
    const d = new Date();
    d.setDate(d.getDate() - n);
    d.setHours(hour, minute, 0, 0);
    return d.toISOString();
  };
  M.now = () => new Date().toISOString();
  M.year = () => new Date().getFullYear();

  // --- Geld (Decimal als Text) ---------------------------------------------------------------

  /** Kaufmännisch runden (halbe Einheiten von null weg), wie RoundingStrategy::MidpointAwayFromZero. */
  M.round = (x, dp) => {
    const f = 10 ** dp;
    return (Math.sign(x) * Math.round(Math.abs(x) * f + 1e-7)) / f;
  };
  /** Decimal aus JSON: Text oder Zahl, sonst null. */
  M.parseDec = (v) => {
    if (v === null || v === undefined || v === "") return null;
    const n = typeof v === "number" ? v : Number(String(v).trim());
    return Number.isFinite(n) ? n : NaN;
  };
  M.money = (n) => M.round(n, 2).toFixed(2);
  /** Menge oder Prozent ohne überflüssige Nullen, z. B. "35.5". */
  M.dec = (n) => String(M.round(n, 3));
  /** EP mit 2 oder 3 Nachkommastellen. */
  M.epStr = (n) => (M.round(n, 2) === M.round(n, 3) ? M.round(n, 2).toFixed(2) : M.round(n, 3).toFixed(3));
  /** Position::computed_gp: EP auf 3 Stellen, Menge × EP auf Cent. */
  M.computedGp = (menge, ep) => M.round(menge * M.round(ep, 3), 2);

  console.assert(M.computedGp(25, 12.345) === 308.63, "GP-Rundung 25 × 12,345");
  console.assert(M.computedGp(1, 0.125) === 0.13, "GP-Rundung halbe Cent");
  console.assert(M.computedGp(100, 1.00049) === 100, "GP mit EP auf 3 Stellen");
  console.assert(M.money(1.005) === "1.01", "Geld kaufmännisch");

  // --- Einheiten (lv_model::Unit, serde snake_case) ----------------------------------------

  M.units = {
    m: "m", m2: "m²", m3: "m³", stk: "St", t: "t", kg: "kg", l: "l", h: "h",
    tag: "Tag", wo: "Wo", psch: "psch", st_wo: "StWo", m_wo: "mWo",
  };
  /** Einheit aus Rohtext (Preisarchiv) → Unit-Code, sonst null. */
  M.unitOf = (raw) => {
    if (!raw) return null;
    const s = raw.trim().toLowerCase().replace(/\.$/, "");
    const map = {
      m: "m", lfm: "m", "m²": "m2", m2: "m2", qm: "m2", "m³": "m3", m3: "m3", cbm: "m3",
      st: "stk", stk: "stk", stück: "stk", t: "t", to: "t", kg: "kg", h: "h", std: "h",
      psch: "psch", pa: "psch", tag: "tag", wo: "wo", stwo: "st_wo", mwo: "m_wo",
    };
    return map[s] || null;
  };

  // --- Ähnlichkeit (Preisvorschläge, Preisauskunft) ----------------------------------------

  const STOP = new Set([
    "und", "mit", "inkl", "liefern", "einbauen", "herstellen", "der", "die", "das", "von", "für",
    "aus", "auf", "ein", "eine", "in", "im", "nach", "bis", "setzen", "verlegen",
  ]);
  M.tokens = (s) =>
    String(s || "")
      .toLowerCase()
      .split(/[^a-zäöüß0-9]+/)
      .filter((t) => t.length >= 3 && !STOP.has(t));
  /** Ähnlichkeit 0–1: Anteil gemeinsamer Wörter (Teilwörter zählen, z. B. pflaster/betonsteinpflaster). */
  M.similarity = (a, b) => {
    const A = M.tokens(a);
    const B = M.tokens(b);
    if (!A.length || !B.length) return 0;
    const hit = (x, ys) => ys.some((y) => y.includes(x) || x.includes(y));
    const m = A.filter((x) => hit(x, B)).length + B.filter((y) => hit(y, A)).length;
    return M.round(m / (A.length + B.length), 2);
  };

  // --- Leistungskatalog (für LVs, Import und Preisarchiv) ----------------------------------

  // menge: [von, bis] je Größe 1; ohne menge: Pauschale ohne Mengenangabe.
  const CATALOG = {
    be: {
      name: "Baustelleneinrichtung",
      items: [
        { kt: "Baustelle einrichten, vorhalten und räumen", unit: "psch", ep: 2400,
          lt: "Baustelleneinrichtung für alle Leistungen dieses LV einschließlich Baustrom, Bauwasser, Sanitärcontainer und Lagerflächen. Vorhalten während der gesamten Bauzeit, anschließend räumen und Flächen wiederherstellen." },
        { kt: "Bauzaun mobil aufstellen, vorhalten und abbauen", unit: "m", ep: 7.9, menge: [40, 120],
          lt: "Mobiler Bauzaun, Höhe 2,00 m, mit Fußplatten und Schellen, einschließlich Vorhaltung bis 8 Wochen." },
        { kt: "Bauschild 2,0 x 1,5 m aufstellen", unit: "stk", ep: 480, menge: [1, 1],
          lt: "Bauschild nach Vorgabe des Auftraggebers, Druck auf Alu-Verbundplatte, auf Kanthölzern gegründet." },
        { kt: "Verkehrssicherung nach RSA, Pauschale", unit: "psch", ep: 950, art: "bedarf",
          lt: "Verkehrssicherung für Arbeiten im öffentlichen Verkehrsraum nach verkehrsrechtlicher Anordnung. Nur auf Anordnung des AG." },
      ],
    },
    erd: {
      name: "Erdarbeiten",
      items: [
        { kt: "Oberboden abtragen und seitlich lagern", unit: "m2", ep: 3.2, menge: [300, 900],
          lt: "Oberboden der Bodengruppe 1 nach DIN 18915 in einer Stärke von ca. 20 cm abtragen und auf der Baustelle in Mieten bis 1,50 m Höhe lagern." },
        { kt: "Oberboden laden, abfahren und entsorgen", unit: "m3", ep: 24.5, menge: [40, 150],
          lt: "Überschüssigen Oberboden laden, abfahren und einer zugelassenen Verwertung zuführen. Entsorgungsnachweis ist vorzulegen.",
          ek: { bez: "Annahme Oberboden unbelastet Z0", lieferant: "Recyclinghof Muster GmbH", ep: 9.8, einheit: "t" } },
        { kt: "Boden lösen, laden und abfahren, Bodenklasse 3–5", unit: "m3", ep: 28.9, menge: [60, 250],
          lt: "Boden der Homogenbereiche 2 und 3 lösen, laden und abfahren. Verwertung durch den AN." },
        { kt: "Planum herstellen, Toleranz ±2 cm", unit: "m2", ep: 1.85, menge: [300, 1200],
          lt: "Planum auf Erdplanum profilgerecht herstellen und verdichten, Ev2 ≥ 45 MN/m²." },
        { kt: "Frostschutzschicht 0/32 liefern und einbauen, d = 30 cm", unit: "m2", ep: 14.9, menge: [150, 600],
          lt: "Frostschutzmaterial 0/32 nach TL SoB-StB liefern, lagenweise einbauen und verdichten, Ev2 ≥ 120 MN/m².",
          ek: { bez: "Frostschutzkies 0/32 lose", lieferant: "Kieswerk Donau Beispiel GmbH", ep: 14.2, einheit: "t" } },
        { kt: "Schottertragschicht 0/45 liefern und einbauen, d = 20 cm", unit: "m2", ep: 12.4, menge: [150, 600],
          lt: "Schottertragschicht aus Kalkstein-Schotter 0/45 liefern, einbauen und verdichten, Ev2 ≥ 150 MN/m²." },
      ],
    },
    ent: {
      name: "Entwässerung",
      items: [
        { kt: "Drainageleitung DN 100 verlegen, inkl. Kiesummantelung", unit: "m", ep: 18.6, menge: [40, 180],
          lt: "Teilgelochtes PVC-Dränrohr DN 100 im vorhandenen Graben verlegen, mit Filterkies 8/16 ummanteln und Filtervlies einschlagen.",
          ek: { bez: "Drainagerohr PVC DN 100 gelocht, Ring 50 m", lieferant: "Baustoff Muster KG", ep: 1.65, einheit: "m" } },
        { kt: "Kontrollschacht DN 315 setzen", unit: "stk", ep: 285, menge: [2, 6],
          lt: "Kunststoff-Kontrollschacht DN 315 mit Teleskop und Gussabdeckung Klasse B 125 setzen und anschließen." },
        { kt: "Straßenablauf 500/500 setzen und anschließen", unit: "stk", ep: 410, menge: [2, 8],
          lt: "Straßenablauf aus Betonfertigteilen mit Schlammeimer und Aufsatz Klasse D 400 setzen und an die Grundleitung anschließen." },
        { kt: "Entwässerungsrinne Betonfertigteil 16/20 verlegen", unit: "m", ep: 38.5, menge: [20, 80],
          lt: "Muldenrinne aus Beton 16/20 cm in Beton C20/25 mit Rückenstütze versetzen, Fugen vermörteln." },
        { kt: "Kastenrinne mit Gussabdeckung Klasse C 250", unit: "m", ep: 96, menge: [6, 24],
          lt: "Kastenrinne NW 100 aus Polymerbeton mit Guss-Stegrost, einschließlich Stirnwänden und Einlaufkasten.",
          ek: { bez: "Kastenrinne NW 100 Polymerbeton mit Gussrost, 1 m", lieferant: "Baustoff Muster KG", ep: 61.4, einheit: "St" } },
      ],
    },
    weg: {
      name: "Wegebau und Pflasterarbeiten",
      items: [
        { kt: "Pflasterdecke aufnehmen und Material seitlich lagern", unit: "m2", ep: 9.4, menge: [30, 120],
          lt: "Vorhandenes Betonsteinpflaster aufnehmen, reinigen und zur Wiederverwendung auf Paletten lagern." },
        { kt: "Betonsteinpflaster 8 cm, grau, im Läuferverband verlegen", unit: "m2", ep: 42.8, menge: [120, 480],
          lt: "Betonsteinpflaster 20/10/8 cm, Farbe grau, im Läuferverband auf 4 cm Pflasterbett aus Brechsand-Splitt 0/5 verlegen, abrütteln und mit Fugensand einkehren.",
          ek: { bez: "Betonpflaster 20/10/8 grau, Lagenware", lieferant: "Steinwerk Donau Beispiel GmbH", ep: 15.9, einheit: "m²" } },
        { kt: "Betonsteinpflaster 8 cm, anthrazit, Ökopflaster mit Rasenfuge", unit: "m2", ep: 48.5, menge: [60, 240],
          lt: "Versickerungsfähiges Betonpflaster mit Abstandshaltern, Fugen mit Substrat verfüllen und mit Kräuterrasen ansäen.",
          ek: { bez: "Ökopflaster 8 cm anthrazit mit Rasenfuge", lieferant: "Steinwerk Donau Beispiel GmbH", ep: 21.3, einheit: "m²" } },
        { kt: "Natursteinpflaster Granit 9/11 in Segmentbögen verlegen", unit: "m2", ep: 118, menge: [20, 90],
          lt: "Granit-Kleinpflaster 9/11 cm, grau, in Segmentbögen auf gebundener Bettung verlegen und mit Pflasterfugenmörtel verfugen." },
        { kt: "Tiefbord 8/25 in Beton C20/25 setzen", unit: "m", ep: 24.9, menge: [60, 260],
          lt: "Tiefbordstein 8/25/100 cm aus Beton in Betonbettung mit Rückenstütze C20/25 setzen.",
          ek: { bez: "Tiefbord 8/25/100 grau", lieferant: "Steinwerk Donau Beispiel GmbH", ep: 4.6, einheit: "St" } },
        { kt: "Hochbord 15/30 in Beton setzen", unit: "m", ep: 36.2, menge: [30, 140],
          lt: "Hochbordstein 15/30/100 cm, Anlauf 3 cm, in Beton C20/25 mit Rückenstütze setzen." },
        { kt: "Rasenkantenstein 5/25 setzen", unit: "m", ep: 16.8, menge: [40, 160],
          lt: "Rasenkantenstein 5/25/100 cm aus Beton, grau, in Beton setzen, Oberkante bündig mit Rasen." },
        { kt: "Wassergebundene Wegedecke 0/16 herstellen", unit: "m2", ep: 17.5, menge: [80, 400],
          lt: "Wassergebundene Wegedecke aus Kalkstein-Brechsand 0/16 in 6 cm Stärke einbauen, wässern und walzen." },
        { kt: "Betonplatten 40x40x5 im Splittbett verlegen", unit: "m2", ep: 39, menge: [20, 80],
          lt: "Terrassenplatten aus Beton 40/40/5 cm, Oberfläche gestrahlt, im Splittbett 2/5 verlegen." },
      ],
    },
    veg: {
      name: "Vegetationsarbeiten",
      items: [
        { kt: "Oberboden liefern und andecken, d = 20 cm", unit: "m3", ep: 32, menge: [40, 160],
          lt: "Oberboden der Bodengruppe 2–4, frei von Wurzelunkräutern, liefern und in 20 cm Stärke andecken.",
          ek: { bez: "Mutterboden gesiebt 0/15", lieferant: "Erdenwerk Beispiel GmbH", ep: 18.5, einheit: "m³" } },
        { kt: "Rasen ansäen, Regelsaatgutmischung RSM 2.3", unit: "m2", ep: 2.4, menge: [200, 1200],
          lt: "Feinplanum herstellen, Rasensaatgut RSM 2.3 (Gebrauchsrasen Spielrasen) mit 25 g/m² ansäen, einarbeiten und walzen.",
          ek: { bez: "Rasensaatgut RSM 2.3 Spielrasen, 10 kg", lieferant: "Saatgut Muster GmbH", ep: 6.9, einheit: "kg" } },
        { kt: "Fertigrasen liefern und verlegen", unit: "m2", ep: 9.8, menge: [60, 300],
          lt: "Fertigrasen (Rollrasen) Gebrauchsrasen liefern, auf vorbereitetem Planum verlegen, andrücken und wässern." },
        { kt: "Hainbuchenhecke Carpinus betulus, 125–150, 3 St/m pflanzen", unit: "m", ep: 54, menge: [20, 90],
          lt: "Carpinus betulus, Heckenpflanze mit Ballen, 125–150 cm, 3 Stück je laufenden Meter, einschließlich Pflanzgraben, Bodenverbesserung und Wässern.",
          ek: { bez: "Carpinus betulus Hecke mB 125-150", lieferant: "Baumschule Beispiel GmbH", ep: 11.8, einheit: "St" } },
        { kt: "Solitärbaum Acer campestre, StU 18–20, pflanzen inkl. Verankerung", unit: "stk", ep: 690, menge: [3, 12],
          lt: "Feldahorn, Hochstamm, 4 x verpflanzt, mit Drahtballen, StU 18–20 cm, einschließlich Pflanzgrube 1,5 x 1,5 m, Dreibock und Gießrand.",
          ek: { bez: "Acer campestre H 4xv mDb 18-20", lieferant: "Baumschule Beispiel GmbH", ep: 385, einheit: "St" } },
        { kt: "Bodendecker Cotoneaster, 9er Topf, 6 St/m² pflanzen", unit: "m2", ep: 31, menge: [30, 160],
          lt: "Cotoneaster dammeri, Topfballen 9 cm, 6 Stück je m², einschließlich Bodenbearbeitung." },
        { kt: "Rindenmulch 0/40 liefern und aufbringen, d = 7 cm", unit: "m2", ep: 6.8, menge: [30, 200],
          lt: "Rindenmulch aus Nadelholz, Körnung 0/40, in 7 cm Stärke auf Pflanzflächen aufbringen.",
          ek: { bez: "Rindenmulch 0-40 lose", lieferant: "Erdenwerk Beispiel GmbH", ep: 38, einheit: "m³" } },
        { kt: "Fertigstellungspflege Rasen bis zur Abnahme", unit: "psch", ep: 850,
          lt: "Pflege der Rasenflächen bis zur Abnahme: mähen, wässern, düngen, Nachsaat von Fehlstellen." },
        { kt: "Entwicklungspflege Pflanzflächen, 2 Jahre", unit: "psch", ep: 2600, art: "bedarf",
          lt: "Entwicklungspflege nach DIN 18919 über zwei Vegetationsperioden. Nur auf Anordnung des AG." },
      ],
    },
    aus: {
      name: "Ausstattung und Spielgeräte",
      items: [
        { kt: "Spielgerät Kletterkombination liefern und montieren", unit: "stk", ep: 14800, menge: [1, 1],
          lt: "Kletterkombination aus Robinienholz mit Rutsche, Kletternetz und Podest, Fallhöhe bis 1,50 m, nach DIN EN 1176, einschließlich Fundamente.",
          ek: { bez: "Kletterkombination Robinie „Burg“ inkl. Fundamentanker", lieferant: "Spielgeräte Muster GmbH", ep: 10900, einheit: "St" } },
        { kt: "Doppelschaukel mit Fallschutz Holzhackschnitzel", unit: "stk", ep: 4950, menge: [1, 1],
          lt: "Doppelschaukel aus Stahl verzinkt, Höhe 2,50 m, mit Flach- und Nestschaukel, einschließlich Fallschutzfläche." },
        { kt: "Sandkasten aus Robinienholz 4 x 4 m", unit: "stk", ep: 2380, menge: [1, 1],
          lt: "Sandkasteneinfassung aus Robinien-Rundhölzern, Spielsand 0/2 in 40 cm Stärke, Vlies als Unterlage." },
        { kt: "Fallschutzkies 2/8 liefern und einbauen, d = 30 cm", unit: "m3", ep: 72, menge: [10, 40],
          lt: "Rundkies 2/8 mm, gewaschen, als Fallschutz nach DIN EN 1177 einbauen." },
        { kt: "Parkbank mit Rückenlehne, Stahl/Holz, aufstellen", unit: "stk", ep: 960, menge: [2, 8],
          lt: "Parkbank, Gestell Stahl feuerverzinkt, Auflage Hartholz, Länge 1,80 m, auf Punktfundamenten verdübeln.",
          ek: { bez: "Parkbank „Classic“ 180 cm, Stahl/Robinie", lieferant: "Stadtmobiliar Beispiel GmbH", ep: 640, einheit: "St" } },
        { kt: "Abfallbehälter 50 l, verzinkt, einbetonieren", unit: "stk", ep: 320, menge: [2, 6],
          lt: "Abfallbehälter mit Regendach und Ascher, Stahl verzinkt, 50 l, auf Pfosten einbetoniert." },
        { kt: "Fahrradanlehnbügel einbetonieren", unit: "stk", ep: 185, menge: [4, 16],
          lt: "Anlehnbügel aus Edelstahlrohr Ø 48 mm, 80 x 80 cm, in Einzelfundamente einbetonieren." },
        { kt: "Stabmattenzaun 1,43 m inkl. Pfosten", unit: "m", ep: 64, menge: [30, 140],
          lt: "Doppelstabmattenzaun 8/6/8, Höhe 1,43 m, anthrazit, Pfosten im Abstand 2,50 m in Beton gesetzt.",
          ek: { bez: "Doppelstabmatte 8/6/8 1430x2510 anthrazit", lieferant: "Zaunbau Muster KG", ep: 38.9, einheit: "St" } },
        { kt: "Holzzaun Lärche, Höhe 1,20 m", unit: "m", ep: 89, menge: [15, 60],
          lt: "Staketenzaun aus sibirischer Lärche, Höhe 1,20 m, auf Pfostenträgern einbetoniert." },
      ],
    },
    std: {
      name: "Stundenlohnarbeiten",
      items: [
        { kt: "Facharbeiter Garten- und Landschaftsbau", unit: "h", ep: 54.5, menge: [20, 60], art: "stundenlohn",
          lt: "Stundenlohnarbeiten nur auf ausdrückliche Anordnung des AG. Stundenzettel sind täglich vorzulegen." },
        { kt: "Helfer", unit: "h", ep: 44, menge: [20, 60], art: "stundenlohn",
          lt: "Stundenlohnarbeiten nur auf ausdrückliche Anordnung des AG." },
        { kt: "Minibagger bis 3 t mit Fahrer", unit: "h", ep: 78, menge: [8, 24], art: "bedarf",
          lt: "Minibagger einschließlich Fahrer, Kraftstoff und Anfahrt, auf Anordnung des AG." },
      ],
    },
  };
  M.catalog = CATALOG;

  const F = (value) => ({ value, conf: 1 });

  /**
   * Baut ein `lv_model::Lv` aus Katalog-Titeln. `priced` 0–1: Anteil der Positionen mit EP.
   * `size` skaliert die Mengen. Das Ergebnis ist JSON wie vom Server.
   */
  M.buildLv = (name, format, titleKeys, { size = 1, priced = 1, prices = 1 } = {}) => {
    const nodes = [
      {
        type: "vorbemerkung",
        text: F(
          "Die Leistungen sind nach VOB/C, insbesondere DIN 18915 bis DIN 18920, auszuführen. " +
            "Einheitspreise verstehen sich netto einschließlich aller Nebenleistungen.",
        ),
      },
    ];
    titleKeys.forEach((key, ti) => {
      const t = CATALOG[key];
      const toz = pad(ti + 1);
      // Nicht jedes LV braucht jede Position: einige weglassen, mindestens drei bleiben.
      let items = t.items.filter(() => M.rnd() > 0.25);
      if (items.length < 3) items = t.items.slice(0, 3);
      const children = items.map((it, pi) => {
        const oz = `${toz}.${String((pi + 1) * 10).padStart(4, "0")}`;
        let menge = null;
        if (it.menge) {
          const raw = between(it.menge[0], it.menge[1]) * (it.menge[0] === it.menge[1] ? 1 : size);
          menge = it.unit === "stk" || it.unit === "h" ? Math.max(1, Math.round(raw)) : M.round(raw, raw > 50 ? 0 : 1);
        }
        let ep = null;
        if (M.rnd() < priced) ep = M.round(it.ep * prices * between(0.92, 1.12), 2);
        let gp = null;
        if (ep !== null) gp = menge === null ? ep : M.computedGp(menge, ep);
        const pos = {
          type: "position",
          oz: F(oz),
          kurztext: F(it.kt),
          langtext: F(it.lt),
          menge: F(menge === null ? null : M.dec(menge)),
          einheit: { value: it.unit, raw: M.units[it.unit], conf: 1 },
          ep: F(ep === null ? null : M.epStr(ep)),
          gp: F(gp === null ? null : M.money(gp)),
          art: it.art || "normal",
        };
        return pos;
      });
      nodes.push({ type: "titel", oz: F(toz), bezeichnung: F(t.name), children });
    });
    return { name, source: { kind: "gaeb", format }, currency: "EUR", oz_mask: [2, 4], nodes };
  };

  /** Alle Positionen in Dokumentreihenfolge (wie `Lv::positions`). */
  M.positions = (lv) => {
    const out = [];
    const walk = (nodes) =>
      nodes.forEach((n) => {
        if (n.type === "position") out.push(n);
        else if (n.type === "titel") walk(n.children);
      });
    walk(lv.nodes);
    return out;
  };

  const COUNTS = new Set(["normal", "zulage", "stundenlohn"]);
  /** Positionen, mit EP, Angebotssumme netto (`Lv::total`). */
  M.lvStats = (lv) => {
    let positions = 0;
    let priced = 0;
    let total = 0;
    for (const p of M.positions(lv)) {
      positions++;
      if (p.ep.value !== null && p.ep.value !== undefined) priced++;
      if (!COUNTS.has(p.art || "normal")) continue;
      const gp = M.parseDec(p.gp.value);
      const menge = M.parseDec(p.menge.value);
      const ep = M.parseDec(p.ep.value);
      if (gp !== null) total += gp;
      else if (menge !== null && ep !== null) total += M.computedGp(menge, ep);
    }
    return { positions, priced, total: M.round(total, 2) };
  };

  /** Netto nach Nachlass (SQL `lv_net`). */
  M.lvNet = (rec) => M.round((M.lvStats(rec.lv).total * (100 - rec.discount_pct)) / 100, 2);

  // --- Stammdaten ----------------------------------------------------------------------------

  const empty = M.has("empty");

  M.db = { company: null, users: [], customers: [], projects: [], lvs: [], reminders: [], prices: [], ek: [], counters: {} };
  const db = M.db;

  db.users = [
    ["k.mustermann", "admin"],
    ["m.berger", "kalkulator"],
    ["s.huber", "kalkulator"],
    ["j.wolf", "kalkulator"],
  ].map(([username, role]) => ({ id: M.uuid(), username, role, disabled: false }));
  const userId = (name) => db.users.find((u) => u.username === name).id;

  // Standardwerte wie `impl Default for Company`.
  M.companyDefaults = () => ({
    name: "", street: "", zip: "", city: "", phone: "", email: "", web: "", ust_id: "", tax_nr: "",
    bank: "", iban: "", bic: "", vat_pct: "19", offer_validity_days: 30,
    payment_terms: "Zahlbar innerhalb von 14 Tagen nach Rechnungsstellung ohne Abzug.",
    offer_intro: "vielen Dank für Ihre Anfrage. Gerne bieten wir Ihnen die folgenden Leistungen an:",
    offer_closing:
      "Wir würden uns freuen, den Auftrag für Sie ausführen zu dürfen. Für Rückfragen stehen wir Ihnen gerne zur Verfügung.",
  });

  db.company = empty
    ? M.companyDefaults()
    : Object.assign(M.companyDefaults(), {
        name: "Muster GaLaBau GmbH",
        street: "Industriestraße 12",
        zip: "93055",
        city: "Regensburg",
        phone: "0941 555 12 30",
        email: "info@muster-galabau.example",
        web: "www.muster-galabau.example",
        ust_id: "DE999999999",
        tax_nr: "244/123/45678",
        bank: "Musterbank Regensburg",
        iban: "DE89 3704 0044 0532 0130 00",
        bic: "COBADEFFXXX",
        offer_closing:
          "Wir würden uns freuen, den Auftrag für Sie ausführen zu dürfen. Für Rückfragen stehen wir Ihnen gerne zur Verfügung.\n\nMit freundlichen Grüßen\nMuster GaLaBau GmbH",
      });

  // [Art, Name, Ansprechpartner, Straße, PLZ, Ort, Telefon, Mobil, E-Mail, Notizen, archiviert, angelegt vor Tagen]
  const CUSTOMERS = [
    ["oeffentlich", "Stadt Musterstadt – Gartenamt", "Frau Dr. Lehner", "Rathausplatz 1", "93047", "Musterstadt", "0941 555 20 10", "", "gartenamt@musterstadt.example", "Rechnungen bitte immer mit Kostenstelle 5800.", false, 420],
    ["oeffentlich", "Gemeinde Beispielhausen – Bauamt", "Herr Seidl", "Hauptstraße 12", "93073", "Beispielhausen", "09401 555 31", "", "bauamt@beispielhausen.example", "", false, 400],
    ["oeffentlich", "Landkreis Musterland – Kreisbauamt", "Herr Brandl", "Altmühlstraße 3", "93309", "Musterland", "09441 555 400", "", "kreisbauamt@lk-musterland.example", "Ausschreibungen laufen über die Vergabeplattform.", false, 390],
    ["oeffentlich", "Markt Donaustetten – Bauverwaltung", "Frau Kerscher", "Marktplatz 5", "93093", "Donaustetten", "09403 555 12", "", "bauverwaltung@donaustetten.example", "", false, 300],
    ["oeffentlich", "Zweckverband Schulzentrum Beispieltal", "Herr Ertl", "Schulstraße 20", "93152", "Beispieltal", "09404 555 70", "", "verwaltung@schulzentrum-beispieltal.example", "", false, 280],
    ["oeffentlich", "Kath. Kirchenstiftung St. Beispiel", "Pfarrer Hofmann", "Kirchplatz 2", "93080", "Pentling", "09405 555 23", "", "pfarramt@st-beispiel.example", "", false, 410],
    ["oeffentlich", "Staatliches Bauamt Musterburg (Beispiel)", "Herr Gruber", "Am Bauhof 8", "93049", "Regensburg", "0941 555 77 00", "", "poststelle@stba-musterburg.example", "", false, 260],
    ["gewerblich", "Stadtwerke Musterstadt Beispiel GmbH", "Herr Dietl", "Werkstraße 4", "93047", "Musterstadt", "0941 555 60 00", "0151 5550 1234", "technik@stadtwerke-musterstadt.example", "", false, 200],
    ["gewerblich", "Wohnbau Donau Beispiel GmbH", "Herr Pfeiffer", "Donaulände 18", "93047", "Regensburg", "0941 555 88 10", "0160 5551 2345", "pfeiffer@wohnbau-donau.example", "Großkunde, Abschlagsrechnungen monatlich.", false, 380],
    ["gewerblich", "Baugenossenschaft Regental Muster eG", "Frau Wimmer", "Regentalstraße 40", "93128", "Regenstauf", "09402 555 66", "", "technik@bg-regental.example", "", false, 330],
    ["gewerblich", "Immobilien Schmid & Partner Beispiel GbR", "Herr Schmid", "Lindenweg 3", "93092", "Barbing", "09401 555 909", "0171 5552 3456", "info@schmid-partner.example", "", false, 150],
    ["gewerblich", "Hotel Am Stadtpark Muster GmbH", "Frau Bauer", "Parkallee 7", "93049", "Regensburg", "0941 555 30 30", "", "direktion@hotel-stadtpark.example", "", false, 120],
    ["gewerblich", "Autohaus Beispiel Bayerwald GmbH", "Herr Kurz", "Gewerbering 15", "93073", "Neutraubling", "09401 555 800", "", "service@autohaus-beispiel.example", "", false, 290],
    ["gewerblich", "Logistikzentrum Ost Muster GmbH & Co. KG", "Herr Rauch", "Hafenstraße 50", "93055", "Regensburg", "0941 555 45 00", "0152 5553 4567", "facility@lz-ost.example", "", false, 60],
    ["gewerblich", "Seniorenresidenz Donaublick Beispiel gGmbH", "Frau Ostermeier", "Uferweg 9", "93093", "Donaustauf", "09403 555 50", "", "verwaltung@donaublick.example", "", false, 90],
    ["gewerblich", "Architekturbüro Lindner Beispiel", "Herr Lindner", "Gesandtenstraße 11", "93047", "Regensburg", "0941 555 14 14", "0170 5554 5678", "buero@architekt-lindner.example", "Vermittelt Privatkunden.", false, 140],
    ["gewerblich", "Hausverwaltung Kraus Muster GmbH", "Frau Kraus", "Bahnhofstraße 22", "93138", "Lappersdorf", "0941 555 99 20", "", "info@hv-kraus.example", "", false, 30],
    ["gewerblich", "Bauträger Sonnenhang Beispiel GmbH", "Herr Vogl", "Am Sonnenhang 1", "93161", "Sinzing", "0941 555 61 61", "", "projekte@sonnenhang-bau.example", "", false, 45],
    ["gewerblich", "Brauerei Gasthof Zur Linde Muster", "Herr Brunner", "Dorfstraße 1", "93105", "Tegernheim", "09403 555 01", "", "wirt@zur-linde.example", "", false, 170],
    ["gewerblich", "Möbelhaus Wagner Beispiel KG", "Herr Wagner", "Industriestraße 80", "93055", "Regensburg", "0941 555 70 70", "", "einkauf@moebel-wagner.example", "Betrieb eingestellt.", true, 700],
    ["gewerblich", "Ingenieurbüro Fuchs & Huber Beispiel", "Frau Fuchs", "Prüfeninger Straße 30", "93049", "Regensburg", "0941 555 31 31", "", "info@ib-fuchs-huber.example", "", false, 160],
    ["privat", "Bauer, Thomas", "", "Birkenweg 4", "93152", "Nittendorf", "09404 555 123", "0151 5555 6789", "t.bauer@mail.example", "Hund im Garten, vorher klingeln.", false, 50],
    ["privat", "Lehmann, Sabine und Peter", "Frau Lehmann", "Ahornstraße 17", "93083", "Obertraubling", "", "0176 5556 7890", "lehmann.familie@mail.example", "", false, 20],
    ["privat", "Fischer, Anna", "", "Rosenstraße 9", "93197", "Zeitlarn", "0941 555 47 11", "", "anna.fischer@mail.example", "", false, 35],
    ["privat", "Weber, Michael", "", "Am Weiher 2", "93173", "Wenzenbach", "", "0162 5557 8901", "m.weber@mail.example", "", false, 8],
    ["privat", "Hartmann, Claudia", "", "Kastanienallee 21", "93051", "Regensburg", "0941 555 82 82", "", "", "", false, 110],
    ["privat", "Schreiner, Josef", "", "Feldweg 6", "93080", "Pentling", "09405 555 66", "", "j.schreiner@mail.example", "", false, 95],
    ["privat", "Neumann, Julia", "", "Hochweg 33", "93049", "Regensburg", "", "0157 5558 9012", "julia.neumann@mail.example", "Dachterrasse 4. OG, Kran nötig?", false, 2],
    ["privat", "Zimmermann, Klaus", "", "Gartenstraße 1", "93128", "Regenstauf", "09402 555 10", "", "", "Verzogen.", true, 650],
    ["privat", "Koch, Martina", "", "Lerchenfeld 12", "93138", "Lappersdorf", "0941 555 23 45", "", "martina.koch@mail.example", "Pflege 14-tägig, Schlüssel im Büro.", false, 430],
  ];

  if (!empty) {
    db.customers = CUSTOMERS.map((c, i) => ({
      id: M.uuid(),
      nr: 10001 + i,
      kind: c[0], name: c[1], contact: c[2], street: c[3], zip: c[4], city: c[5],
      phone: c[6], mobile: c[7], email: c[8], notes: c[9], archived: c[10],
      created_at: M.daysAgo(c[11], 9, 15),
      updated_at: M.daysAgo(Math.min(c[11], 1 + (i * 7) % 40), 14, 30),
    }));
  }
  const cust = (n) => (n ? db.customers[n - 1].id : null);

  // [Kunde (1-basiert, 0 = ohne), Bezeichnung, Status, Straße, PLZ, Ort, Beginn in Tagen, Ende in Tagen, angelegt vor Tagen, archiviert, Notizen]
  const PROJECTS = [
    [1, "Neugestaltung Stadtpark Nord, BA 2", "ausfuehrung", "Parkstraße", "93047", "Musterstadt", -40, 60, 160, false, "Bauleitung: Frau Dr. Lehner, Jour fixe dienstags 9 Uhr."],
    [1, "Spielplatz Am Wasserturm", "angebot", "Am Wasserturm 3", "93047", "Musterstadt", null, null, 30, false, ""],
    [1, "Baumpflanzungen Ringstraße", "auftrag", "Ringstraße", "93047", "Musterstadt", 20, 45, 70, false, "Pflanzzeit beachten, Bäume ab KW 48."],
    [2, "Außenanlagen Kita Sonnenschein", "anfrage", "Schulweg 5", "93073", "Beispielhausen", null, null, 6, false, "Bodengutachten angefragt."],
    [2, "Friedhof Beispielhausen – Urnengräberfeld", "abgerechnet", "Friedhofstraße 1", "93073", "Beispielhausen", -150, -90, 240, false, ""],
    [3, "Schulhof Grundschule Musterland", "angebot", "Schulstraße 4", "93309", "Musterland", null, null, 25, false, ""],
    [3, "Pausenhof Realschule – Entsiegelung", "verloren", "Realschulweg 2", "93309", "Musterland", null, null, 120, false, "Zuschlag an Mitbewerber (ca. 8 % günstiger)."],
    [4, "Marktplatz Donaustetten – Begrünung", "anfrage", "Marktplatz", "93093", "Donaustetten", null, null, 3, false, ""],
    [5, "Sportanlage Schulzentrum – Laufbahnumfeld", "auftrag", "Schulstraße 20", "93152", "Beispieltal", 35, 90, 50, false, ""],
    [6, "Pfarrgarten St. Beispiel", "abgeschlossen", "Kirchplatz 2", "93080", "Pentling", -300, -260, 380, true, ""],
    [7, "Lärmschutzwall B 15 – Bepflanzung", "angebot", "B 15, Abschnitt 3", "93049", "Regensburg", null, null, 40, false, ""],
    [9, "Wohnanlage Donaubogen, Haus A–C", "ausfuehrung", "Donaubogen 2–6", "93047", "Regensburg", -20, 40, 110, false, "Zufahrt nur über Baustraße Nord."],
    [9, "Tiefgaragendach Donaubogen – Intensivbegrünung", "anfrage", "Donaubogen 2–6", "93047", "Regensburg", null, null, 10, false, "Statik: max. 800 kg/m² Auflast."],
    [10, "Innenhof Regental-Siedlung", "angebot", "Regentalstraße 40", "93128", "Regenstauf", null, null, 18, false, ""],
    [10, "Mietergärten Am Hang", "abgerechnet", "Am Hang 3", "93128", "Regenstauf", -120, -80, 200, false, ""],
    [11, "Reihenhauszeile Lindenweg – Vorgärten", "auftrag", "Lindenweg 3–11", "93092", "Barbing", 10, 30, 45, false, ""],
    [12, "Hotelterrasse und Biergarten", "ausfuehrung", "Parkallee 7", "93049", "Regensburg", -10, 25, 80, false, "Arbeiten nur bis 18 Uhr (Hotelbetrieb)."],
    [13, "Ausstellungsfläche Autohaus – Pflasterung", "abgeschlossen", "Gewerbering 15", "93073", "Neutraubling", -200, -170, 260, false, ""],
    [14, "Logistikzentrum Ost – Außenanlagen", "angebot", "Hafenstraße 50", "93055", "Regensburg", null, null, 35, false, ""],
    [15, "Demenzgarten Seniorenresidenz", "auftrag", "Uferweg 9", "93093", "Donaustauf", 40, 100, 60, false, "Rundweg barrierefrei, Hochbeete unterfahrbar."],
    [16, "Privatgarten Villa Lindner", "verloren", "Hangstraße 8", "93049", "Regensburg", null, null, 90, false, ""],
    [17, "Grünpflege Wohnanlagen 2027 (Rahmenvertrag)", "anfrage", "", "93138", "Lappersdorf", null, null, 2, false, "12 Objekte, Pflegeplan folgt."],
    [18, "Baugebiet Sonnenhang – Straßenbegleitgrün", "angebot", "Am Sonnenhang", "93161", "Sinzing", null, null, 22, false, ""],
    [19, "Biergarten Zur Linde – Kiesfläche", "abgerechnet", "Dorfstraße 1", "93105", "Tegernheim", -100, -85, 150, false, ""],
    [21, "Regenrückhaltebecken Gewerbegebiet Süd", "verloren", "Gewerbegebiet Süd", "93055", "Regensburg", null, null, 140, true, ""],
    [22, "Garten Bauer – Terrasse und Rasen", "ausfuehrung", "Birkenweg 4", "93152", "Nittendorf", -5, 12, 40, false, ""],
    [23, "Gartenneuanlage Lehmann", "angebot", "Ahornstraße 17", "93083", "Obertraubling", null, null, 12, false, "Wünscht Natursteinoptik."],
    [24, "Hecke und Zaun Fischer", "auftrag", "Rosenstraße 9", "93197", "Zeitlarn", 7, 9, 28, false, ""],
    [25, "Pool-Umfeld Weber", "anfrage", "Am Weiher 2", "93173", "Wenzenbach", null, null, 5, false, ""],
    [26, "Vorgarten Hartmann", "abgeschlossen", "Kastanienallee 21", "93051", "Regensburg", -60, -55, 100, false, ""],
    [27, "Hofeinfahrt Schreiner – Pflaster", "abgerechnet", "Feldweg 6", "93080", "Pentling", -45, -40, 85, false, ""],
    [28, "Dachterrasse Neumann", "anfrage", "Hochweg 33", "93049", "Regensburg", null, null, 1, false, ""],
    [30, "Gartenpflege Koch", "abgeschlossen", "Lerchenfeld 12", "93138", "Lappersdorf", -330, -30, 400, true, ""],
    [8, "Pumpwerk Mitte – Außenanlagen", "ausfuehrung", "Werkstraße 4", "93047", "Musterstadt", -30, 20, 95, false, ""],
    [0, "Musterfläche Betriebshof (intern)", "anfrage", "Industriestraße 12", "93055", "Regensburg", null, null, 15, false, "Eigenes Projekt, kein Kunde."],
  ];

  /** Nächste Nummer A-/P-JJJJ-NNNN (wie db::counters::next). */
  M.nextNr = (kind, year = M.year()) => {
    const key = `${kind}-${year}`;
    db.counters[key] = (db.counters[key] || 0) + 1;
    return `${kind}-${year}-${String(db.counters[key]).padStart(4, "0")}`;
  };

  if (!empty) {
    db.projects = PROJECTS.map((p, i) => ({
      id: M.uuid(),
      nr: "",
      name: p[1],
      customer_id: cust(p[0]),
      status: p[2],
      street: p[3], zip: p[4], city: p[5],
      start_date: p[6] === null ? null : M.dateIn(p[6]),
      end_date: p[7] === null ? null : M.dateIn(p[7]),
      notes: p[10],
      archived: p[9],
      created_at: M.daysAgo(p[8], 8, 40),
      updated_at: M.daysAgo(Math.min(p[8], (i * 5) % 30), 16, 5),
    }));
    // Projektnummern in Anlagereihenfolge je Jahr.
    [...db.projects]
      .sort((a, b) => a.created_at.localeCompare(b.created_at))
      .forEach((p) => (p.nr = M.nextNr("P", new Date(p.created_at).getFullYear())));
  }
  const proj = (n) => (n ? db.projects[n - 1].id : null);

  // [Projekt (1-basiert, 0 = ohne), Bezeichnung, Format, Datei, Titel, Größe, Anteil mit EP, Status,
  //  Abgabe in Tagen, Nachlass %, angelegt vor Tagen, geändert vor Tagen, Ersteller, Notizen]
  const LVS = [
    [4, "Außenanlagen Kita Sonnenschein", "X83", "LV_Kita_Sonnenschein.X83", ["be", "erd", "weg", "veg", "aus"], 1, 0.55, "entwurf", 3, 0, 5, 0, "m.berger", "Spielgeräte nach Rücksprache Elternbeirat."],
    [8, "Begrünung Marktplatz Donaustetten", "D83", "MARKTPL.D83", ["be", "erd", "veg"], 0.6, 0, "entwurf", 10, 0, 2, 2, "s.huber", ""],
    [13, "Intensivbegrünung Tiefgaragendach", "X83", "TG-Dach_Donaubogen.X83", ["be", "erd", "ent", "veg"], 0.8, 0.85, "entwurf", -2, 0, 9, 1, "m.berger", "Substrat mit Statiker abklären."],
    [22, "Grünpflege Wohnanlagen 2027", "X83", "Pflege_2027.X83", ["veg", "std"], 1.5, 0.3, "entwurf", 25, 0, 2, 2, "j.wolf", ""],
    [29, "Pool-Umfeld Weber", "X83", "Angebot_Weber.X83", ["weg", "veg"], 0.3, 1, "entwurf", null, 0, 4, 3, "m.berger", ""],
    [35, "Musterfläche Betriebshof", "D83", "BETRIEBSHOF.D83", ["weg"], 0.2, 0, "entwurf", null, 0, 14, 14, "k.mustermann", ""],
    [0, "Ausschreibung Radweg Beispieltal", "X83", "Radweg_Beispieltal_LV.X83", ["be", "erd", "ent", "weg"], 1.2, 0.2, "entwurf", 6, 0, 7, 4, "s.huber", "Noch keinem Projekt zugeordnet."],
    [2, "Spielplatz Am Wasserturm", "X83", "Spielplatz_Wasserturm.X83", ["be", "erd", "weg", "aus", "veg"], 0.7, 1, "abgegeben", -14, 0, 28, 12, "m.berger", ""],
    [6, "Schulhof Grundschule Musterland", "D83", "SCHULHOF.D83", ["be", "erd", "ent", "weg", "veg"], 1.1, 1, "abgegeben", -9, 3, 24, 10, "s.huber", "Nachlass 3 % bei Zuschlag bis Jahresende."],
    [11, "Bepflanzung Lärmschutzwall B 15", "X83", "B15_Bepflanzung.X83", ["be", "veg"], 1.4, 1, "abgegeben", -20, 0, 38, 21, "j.wolf", ""],
    [14, "Innenhof Regental-Siedlung", "X83", "Innenhof_Regental.X83", ["erd", "weg", "veg", "aus"], 0.8, 1, "abgegeben", -5, 2.5, 17, 6, "m.berger", ""],
    [19, "Außenanlagen Logistikzentrum Ost", "D83", "LZOST.D83", ["be", "erd", "ent", "weg", "veg"], 1.8, 1, "abgegeben", -3, 0, 33, 4, "k.mustermann", ""],
    [27, "Gartenneuanlage Lehmann", "X83", "Angebot_Lehmann.X83", ["weg", "veg"], 0.35, 1, "abgegeben", null, 0, 11, 8, "m.berger", ""],
    [1, "Stadtpark Nord, BA 2", "X83", "Stadtpark_Nord_BA2.X83", ["be", "erd", "ent", "weg", "veg", "aus"], 1.6, 1, "beauftragt", -120, 0, 150, 60, "k.mustermann", "Auftrag vom Stadtrat bestätigt."],
    [12, "Wohnanlage Donaubogen – Außenanlagen", "D83", "DONAUBOG.D83", ["be", "erd", "ent", "weg", "veg"], 1.3, 1, "beauftragt", -70, 2, 105, 40, "s.huber", ""],
    [17, "Hotelterrasse und Biergarten", "X83", "Hotel_Stadtpark_Terrasse.X83", ["weg", "veg", "aus"], 0.6, 1, "beauftragt", -50, 0, 75, 30, "m.berger", ""],
    [3, "Baumpflanzungen Ringstraße", "X83", "Ringstrasse_Baeume.X83", ["be", "veg"], 0.9, 1, "beauftragt", -35, 0, 65, 20, "j.wolf", ""],
    [7, "Entsiegelung Pausenhof Realschule", "X83", "Pausenhof_RS.X83", ["be", "erd", "weg", "veg"], 1, 1, "verloren", -95, 0, 118, 80, "s.huber", ""],
    [21, "Privatgarten Villa Lindner", "X83", "Villa_Lindner.X83", ["weg", "veg", "aus"], 0.5, 1, "verloren", -60, 5, 88, 55, "m.berger", "Kunde hat sich für Eigenleistung entschieden."],
    [25, "Regenrückhaltebecken Gewerbegebiet Süd", "D83", "RRB_SUED.D83", ["erd", "ent", "veg"], 1.2, 0.4, "zurueckgezogen", -110, 0, 138, 100, "k.mustermann", "Zurückgezogen: Kapazität fehlte."],
  ];

  if (!empty) {
    // Angebotsnummern in Abgabe-Reihenfolge.
    const submitted = [];
    db.lvs = LVS.map((l, i) => {
      const lv = M.buildLv(l[1], l[2], l[4], { size: l[5], priced: l[6] });
      const created = M.daysAgo(l[10], 8, 30);
      const updated = M.daysAgo(l[11], 15, 10 + i);
      const status = l[7];
      const wasSubmitted = status !== "entwurf";
      const rec = {
        id: M.uuid(),
        name: l[1],
        format: l[2],
        file_name: l[3],
        revision: 1 + (i % 5),
        created_by: l[12],
        created_at: created,
        updated_at: updated,
        status,
        status_changed_at: status === "entwurf" ? null : updated,
        offer_nr: null,
        project_id: proj(l[0]),
        due_at: l[8] === null ? null : M.daysAgo(-l[8], 12, 0),
        submitted_at: wasSubmitted ? M.daysAgo(Math.max(l[11], 1) + 2, 11, 0) : null,
        discount_pct: l[9],
        notes: l[13],
        lv,
        warnings: l[2].startsWith("D") ? ["Satzart 26 (Langtext-Formatierung) in 3 Zeilen ignoriert."] : [],
      };
      if (wasSubmitted) submitted.push(rec);
      return rec;
    });
    submitted
      .sort((a, b) => a.submitted_at.localeCompare(b.submitted_at))
      .forEach((r) => (r.offer_nr = M.nextNr("A", new Date(r.submitted_at).getFullYear())));
  }
  const lvId = (n) => (n ? db.lvs[n - 1].id : null);

  // [Aufgabe, fällig in Tagen, erledigt vor Tagen (null = offen), Kunde, Projekt, Angebot, zugewiesen, angelegt von]
  const REMINDERS = [
    ["Aufmaß Stadtpark Nord prüfen", -3, null, 0, 1, 0, "m.berger", "k.mustermann"],
    ["Rückfrage Bodengutachten Kita an Gemeinde", -1, null, 2, 4, 1, "s.huber", "m.berger"],
    ["Nachtragsangebot Hotelterrasse schreiben", -6, null, 0, 17, 0, null, "m.berger"],
    ["Angebot Tiefgaragendach fertig kalkulieren", 0, null, 0, 13, 3, "m.berger", "m.berger"],
    ["Frau Dr. Lehner wegen Spielplatz anrufen", 0, null, 1, 2, 0, null, "s.huber"],
    ["Pflanzenliste an Baumschule schicken", 0, null, 0, 3, 0, "j.wolf", "k.mustermann"],
    ["Nachfassen Angebot Schulhof Musterland", 2, null, 0, 6, 9, "s.huber", "s.huber"],
    ["Baustellentermin Wohnanlage Donaubogen", 4, null, 0, 12, 0, "k.mustermann", "k.mustermann"],
    ["Pflastermuster für Familie Lehmann bestellen", 6, null, 23, 27, 0, "m.berger", "m.berger"],
    ["Abgabe Begrünung Marktplatz vorbereiten", 9, null, 0, 8, 2, "s.huber", "s.huber"],
    ["Rahmenvertrag Grünpflege: Objektliste anfordern", 14, null, 17, 0, 0, null, "j.wolf"],
    ["Fertigstellungspflege Biergarten Zur Linde abnehmen", 21, null, 19, 24, 0, "j.wolf", "k.mustermann"],
    ["Gewährleistung Ausstellungsfläche Autohaus prüfen", 60, null, 0, 18, 0, null, "k.mustermann"],
    ["Winterdienst-Einsatzplan aktualisieren", 1, null, 0, 0, 0, "m.berger", "k.mustermann"],
    ["Angebot Spielplatz Am Wasserturm abgeben", -12, 12, 0, 2, 8, "m.berger", "m.berger"],
    ["Kundentermin Garten Bauer", -8, 8, 22, 26, 0, "m.berger", "m.berger"],
    ["Schlussrechnung Mietergärten Am Hang", -30, 28, 0, 15, 0, "s.huber", "s.huber"],
  ];

  if (!empty) {
    db.reminders = REMINDERS.map((r, i) => ({
      id: M.uuid(),
      title: r[0],
      due_date: M.dateIn(r[1]),
      done_at: r[2] === null ? null : M.daysAgo(r[2], 16, 20),
      customer_id: cust(r[3]),
      project_id: proj(r[4]),
      lv_id: lvId(r[5]),
      assigned_to: r[6] ? userId(r[6]) : null,
      created_by: r[7],
      created_at: M.daysAgo(Math.max(0, -r[1]) + 3 + (i % 4), 9, 0),
    }));
  }

  // --- Preisarchiv (frühere Abgaben) und Einkaufspreise (Lieferantenbelege) ----------------

  const HISTORY = [
    ["Außenanlagen Grundschule Beispielhausen", 2023, "X84", 84],
    ["Wohnanlage Am Mühlbach (Muster)", 2024, "D84", 84],
    ["Spielplatz Lindenpark", 2024, "X86", 86],
    ["Kita Regenbogen Musterstadt", 2025, "X84", 84],
    ["Parkplatz Gewerbepark Nord (Beispiel)", 2025, "D84", 84],
    ["Friedhof Musterland – Erweiterung", 2026, "X86", 86],
  ];
  if (!empty) {
    let n = 0;
    for (const t of Object.values(CATALOG)) {
      for (const it of t.items) {
        for (let k = 0; k < 2; k++) {
          const h = HISTORY[n++ % HISTORY.length];
          const ageDays = Math.round((M.year() - h[1]) * 365 + between(-150, 20));
          db.prices.push({
            ep: M.epStr(M.round(it.ep * between(0.85, 1.12), 2)),
            einheit: M.units[it.unit],
            menge: it.menge ? M.dec(M.round(between(it.menge[0], it.menge[1]), 0)) : null,
            kurztext: it.kt,
            lv_name: h[0],
            phase: h[3],
            path: `Angebote/${h[1]}/${h[0]}/${h[3] === 86 ? "Auftrag" : "Abgabe"}.${h[2]}`,
            date: M.daysAgo(Math.max(ageDays, 20), 11, 0),
          });
        }
        if (it.ek) {
          for (let k = 0; k < 2; k++) {
            const age = Math.round(between(15, 500));
            const d = new Date(Date.now() - age * 86400000);
            db.ek.push({
              ep: M.epStr(M.round(it.ek.ep * between(0.94, 1.08), 2)),
              einheit: it.ek.einheit,
              menge: M.dec(Math.round(between(10, 400))),
              bezeichnung: it.ek.bez,
              lieferant: it.ek.lieferant,
              date: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`,
              path: `Lieferanten/${it.ek.lieferant}/${d.getFullYear()}/${k ? "AB" : "Angebot"}_${10000 + Math.round(M.rnd() * 89999)}.pdf`,
            });
          }
        }
      }
    }
  }

  // --- Abbildung auf die DTOs (crates/api-types/src/client.rs) -----------------------------

  const byId = (list, id) => list.find((x) => x.id === id) || null;
  M.find = {
    customer: (id) => byId(db.customers, id),
    project: (id) => byId(db.projects, id),
    lv: (id) => byId(db.lvs, id),
    reminder: (id) => byId(db.reminders, id),
    user: (id) => byId(db.users, id),
  };

  M.dto = {
    /** `Customer` */
    customer: (c) => ({
      id: c.id, nr: c.nr, kind: c.kind, name: c.name, contact: c.contact, street: c.street,
      zip: c.zip, city: c.city, phone: c.phone, mobile: c.mobile, email: c.email, notes: c.notes,
      archived: c.archived,
      project_count: db.projects.filter((p) => p.customer_id === c.id).length,
      created_at: c.created_at, updated_at: c.updated_at,
    }),

    /** `CustomerRef` oder null */
    customerRef: (id) => {
      const c = M.find.customer(id);
      return c ? { id: c.id, nr: c.nr, name: c.name } : null;
    },

    /** `Project` */
    project: (p) => {
      const offers = db.lvs.filter((l) => l.project_id === p.id);
      const total = offers
        .filter((l) => l.status !== "verloren" && l.status !== "zurueckgezogen")
        .reduce((s, l) => s + M.lvNet(l), 0);
      return {
        id: p.id, nr: p.nr, name: p.name, customer: M.dto.customerRef(p.customer_id),
        status: p.status, street: p.street, zip: p.zip, city: p.city,
        start_date: p.start_date, end_date: p.end_date, notes: p.notes, archived: p.archived,
        offer_count: offers.length, offer_total: M.money(total),
        created_at: p.created_at, updated_at: p.updated_at,
      };
    },

    /** `ProjectRef` oder null */
    projectRef: (id) => {
      const p = M.find.project(id);
      if (!p) return null;
      const c = M.find.customer(p.customer_id);
      return { id: p.id, nr: p.nr, name: p.name, customer_name: c ? c.name : null };
    },

    /** `LvSummary` */
    summary: (l) => {
      const s = M.lvStats(l.lv);
      return {
        id: l.id, name: l.name, format: l.format, file_name: l.file_name,
        positions: s.positions, priced: s.priced, total: M.money(s.total), revision: l.revision,
        created_by: l.created_by, created_at: l.created_at, updated_at: l.updated_at,
        status: l.status, offer_nr: l.offer_nr, project: M.dto.projectRef(l.project_id),
        due_at: l.due_at, submitted_at: l.submitted_at,
        discount_pct: l.discount_pct.toFixed(2), // numeric(5,2) wie in der Datenbank
        notes: l.notes,
      };
    },

    /** Mögliche Exporte je Quellformat (`exports` im Server). */
    exports: (format) => {
      const out = [];
      if (format.startsWith("X")) out.push("x84");
      else if (format.startsWith("D")) out.push("d84");
      out.push("xlsx");
      return out;
    },

    /** `LvDetail` */
    lvDetail: (l) => ({
      summary: M.dto.summary(l),
      lv: l.lv,
      warnings: l.warnings,
      exports: M.dto.exports(l.format),
    }),

    /** `Reminder` */
    reminder: (r) => {
      const c = M.find.customer(r.customer_id);
      const p = M.find.project(r.project_id);
      const l = M.find.lv(r.lv_id);
      const u = M.find.user(r.assigned_to);
      return {
        id: r.id, title: r.title, due_date: r.due_date, done_at: r.done_at,
        customer_id: r.customer_id, customer_name: c ? c.name : null,
        project_id: r.project_id, project_label: p ? `${p.nr} ${p.name}` : null,
        lv_id: r.lv_id, lv_name: l ? l.name : null,
        assigned_to: r.assigned_to, assigned_name: u ? u.username : null,
        created_by: r.created_by, created_at: r.created_at,
      };
    },

    /** `UserBrief` */
    user: (u) => ({ id: u.id, username: u.username, role: u.role }),
  };

  /** Wiedervorlagen gefiltert und sortiert wie db::reminders::list. */
  M.listReminders = ({ openOnly = false, until = null, customer = null, project = null, lv = null, limit = 500 } = {}) =>
    db.reminders
      .filter(
        (r) =>
          (!openOnly || r.done_at === null) &&
          (!until || r.due_date <= until) &&
          (!customer || r.customer_id === customer) &&
          (!project || r.project_id === project) &&
          (!lv || r.lv_id === lv),
      )
      .sort((a, b) => {
        const da = a.done_at !== null;
        const dbb = b.done_at !== null;
        if (da !== dbb) return da ? 1 : -1;
        if (da && a.done_at !== b.done_at) return b.done_at.localeCompare(a.done_at);
        return a.due_date.localeCompare(b.due_date) || a.created_at.localeCompare(b.created_at);
      })
      .slice(0, limit)
      .map(M.dto.reminder);

  /** Angebote, neueste Änderung zuerst (db::lvs::list ohne Filter). */
  M.listLvs = (filter = () => true) =>
    db.lvs
      .filter(filter)
      .sort((a, b) => b.updated_at.localeCompare(a.updated_at))
      .map(M.dto.summary);

  // --- Eingabeprüfungen wie apps/coordinator/src/extract.rs --------------------------------

  const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;
  M.check = {
    line: (field, value, max) => {
      const v = String(value ?? "").trim();
      if (CONTROL.test(v)) throw M.badRequest(`${field}: Zeilenumbrüche und Steuerzeichen sind nicht erlaubt`);
      if ([...v].length > max) throw M.badRequest(`${field}: höchstens ${max} Zeichen`);
      return v;
    },
    required: (field, value, max) => {
      const v = M.check.line(field, value, max);
      if (!v) throw M.badRequest(`${field} fehlt`);
      return v;
    },
    multiline: (field, value, max) => {
      const v = String(value ?? "").replace(/\r\n/g, "\n").trim();
      if (/[\u0000-\u0008\u000b-\u001f\u007f-\u009f]/.test(v)) throw M.badRequest(`${field}: Steuerzeichen sind nicht erlaubt`);
      if ([...v].length > max) throw M.badRequest(`${field}: höchstens ${max} Zeichen`);
      return v;
    },
    email: (value) => {
      const v = M.check.line("E-Mail", value, 200);
      if (!v) return v;
      const at = v.indexOf("@");
      const local = v.slice(0, at);
      const domain = v.slice(at + 1);
      const ok =
        at > 0 && local && domain.includes(".") && !domain.startsWith(".") && !domain.endsWith(".") &&
        !/\s/.test(v) && v.split("@").length === 2;
      if (!ok) throw M.badRequest(`E-Mail „${v}“ ist keine gültige Adresse`);
      return v;
    },
  };
})();
