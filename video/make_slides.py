"""Builds video/slides/slides.tex: one 16:9 page per slide, reusing the
figure code from the report and survey so the video matches the documents."""
import re
import subprocess
from pathlib import Path

root = Path(__file__).resolve().parent.parent
report = (root / "docs/report.tex").read_text()
survey = (root / "docs/survey.tex").read_text()

def figure_body(src, label):
    for m in re.finditer(r"\\begin\{figure\}.*?\\end\{figure\}", src, re.S):
        if f"\\label{{{label}}}" in m.group(0):
            body = re.search(r"\\begin\{tikzpicture\}.*\\end\{tikzpicture\}", m.group(0), re.S).group(0)
            return body.replace("{bench/", "{../../docs/bench/")
    raise KeyError(label)

def table_body(src, label):
    for m in re.finditer(r"\\begin\{table\}.*?\\end\{table\}", src, re.S):
        if f"\\label{{{label}}}" in m.group(0):
            return re.search(r"\\begin\{tabular[x]?\}.*\\end\{tabular[x]?\}", m.group(0), re.S).group(0)
    raise KeyError(label)

standalone = {}

def fig(body, height="0.62\\paperheight"):
    # Each figure is compiled on its own at the report's text width, so plots
    # look exactly as in the report, then scaled onto the slide.
    name = f"fig-{len(standalone) + 1:02d}"
    standalone[name] = body
    return f"\\includegraphics[width=29cm, height={height}, keepaspectratio]{{{name}.pdf}}"

def bullets(items):
    return "\\begin{itemize}\n" + "\n".join(f"\\item {i}" for i in items) + "\n\\end{itemize}"

slides = {
    "title": r"""{\fontsize{54}{60}\selectfont\bfseries LPM: Linux Process Manager\par}
\vspace{1.2cm}{\fontsize{30}{38}\selectfont CSCE 3401 Operating Systems, Fall 2026\par}
\vspace{1.6cm}{\fontsize{26}{34}\selectfont Noor Ibrahim \quad 900230000\par}\vspace{0.3cm}{\fontsize{26}{34}\selectfont Mohamed Azouz \quad 900225230\par}""",
    "agenda": ("Today", bullets(["Why we built it: the survey", "Design, and the textbook ideas behind it",
                                  "Demo: every command, running for real", "Testing and performance"])),
    "survey-coverage": ("Tools in the course comparison articles", fig(figure_body(survey, "fig:mentions"))),
    "survey-capabilities": ("Capabilities per tool (of 12)", fig(figure_body(survey, "fig:coverage"))),
    "survey-gaps": ("What was missing", bullets(["Safe bulk actions: preview, confirm, dry run",
        "Rules that act over time", "Containing one command without a unit file",
        "Explaining process state (who reaps this zombie?)"])),
    "architecture": ("Layered design (OSC 2.8.2)", fig(figure_body(report, "fig:arch"))),
    "pcb": ("The PCB, as Linux shows it (OSC 3.1.3)",
            fig(table_body(survey, "tab:pcb"), height="0.6\\paperheight")),
    "decisions": ("Design decisions", bullets([
        "User mode only; the kernel checks every system call (OSC 1.4.2)",
        "Rules are policy, \\texttt{control} is mechanism (OSC 2.7.2)",
        "Target = PID + start time, so a reused PID is never hit (OSC 3.3.2)",
        "TERM first, KILL after a grace period (OSC 4.6.2--4.6.3)"])),
    "threads": ("Live view: two threads, no locks (OSC 4.1.2, 6.8)", fig(figure_body(report, "fig:threads"), height="0.45\\paperheight")),
    "states": ("Process states, textbook and Linux (OSC 3.1.2)", fig(figure_body(survey, "fig:states"))),
    "kill-flow": ("How lpm kill decides", fig(figure_body(report, "fig:kill"), height="0.52\\paperheight")),
    "run-flow": ("lpm run: fork, set limits, exec, wait (OSC 3.3.1)", fig(figure_body(report, "fig:run"), height="0.56\\paperheight")),
    "rules": ("Watchdog rules", r"""{\fontsize{28}{36}\selectfont\texttt{name=ffmpeg cpu>90 for=30s action=renice:10}}\par\vspace{1cm}
""" + bullets(["Conditions: \\texttt{cpu> mem> rss> threads>}, selectors \\texttt{name= user=}",
               "\\texttt{for=}: must hold for a while (CPU bursts, OSC 5.1.1)",
               "Actions, mild to harsh: alert, renice, stop, kill",
               "\\texttt{--rules-file}, and \\texttt{--log} writes JSON Lines history"])),
    "tests": ("Testing: 158 automated tests", r"""\fontsize{30}{44}\selectfont\begin{tabular}{l r}
Unit (fixed snapshots, injected clock) & 106\\
End-to-end against real processes & 44\\
Fuzz and process churn & 4\\
cgroup v2 (privileged) & 4\\[4pt]
\textbf{Line coverage} & \textbf{92.5\%}
\end{tabular}"""),
    "latency": ("Reading the whole process table", fig(figure_body(report, "fig:latency"))),
    "overhead": ("Cost of watching", fig(figure_body(report, "fig:overhead"))),
    "optimization": ("Finding where the time went", fig(figure_body(report, "fig:opt"), height="0.55\\paperheight")),
    "bugs": ("What testing and review caught", bullets([
        "100,000-deep process tree overflowed the stack $\\to$ iterative walk",
        "\\texttt{lpm list --name X} matched itself $\\to$ excludes itself, like pgrep",
        "Newlines in command lines broke the table $\\to$ shown as ?",
        "Renice in \\texttt{top} skipped the guard $\\to$ checked before acting"])),
    "closing": r"""{\fontsize{44}{50}\selectfont\bfseries LPM\par}\vspace{0.8cm}
{\fontsize{32}{40}\selectfont One static binary. Safe by default.\par}
\vspace{1.5cm}{\fontsize{26}{34}\selectfont Noor Ibrahim \quad Mohamed Azouz\par}\vspace{0.6cm}{\fontsize{22}{30}\selectfont github.com/NoorElshahidi/lpm\par}""",
}

pages = []
for name, content in slides.items():
    if isinstance(content, tuple):
        title, body = content
        page = f"""{{\\fontsize{{40}}{{48}}\\selectfont\\bfseries {title}\\par}}\\vspace{{1cm}}
{{\\fontsize{{26}}{{36}}\\selectfont {body}}}"""
    else:
        page = content
    pages.append(f"% slide: {name}\n\\vspace*{{\\fill}}\\begin{{center}}\n{page}\n\\end{{center}}\\vspace*{{\\fill}}\\newpage")

order = list(slides)
doc = r"""\documentclass{article}
\usepackage{fontspec}
\setmainfont{lmroman10}[Extension=.otf, UprightFont=*-regular, BoldFont=*-bold, ItalicFont=*-italic, BoldItalicFont=*-bolditalic]
\setmonofont{Menlo}[Scale=0.82]
\usepackage[paperwidth=33.867cm, paperheight=19.05cm, margin=1.6cm]{geometry}
\usepackage{amsmath, booktabs, tabularx, array, enumitem, graphicx, adjustbox}
\usepackage{pgfplots, pgfplotstable, tikz}
\usetikzlibrary{arrows.meta,positioning,shapes.geometric,fit,calc}
\pgfplotsset{compat=1.18}
\pagestyle{empty}
\setlength{\parindent}{0pt}
\newcolumntype{L}{>{\raggedright\arraybackslash}X}
\newcommand{\cmd}[1]{\texttt{#1}}
\newcommand{\osc}[1]{[OSC~\S#1]}
\newcommand{\yes}{$\bullet$}\newcommand{\partly}{$\circ$}\newcommand{\no}{--}
\setlist[itemize]{leftmargin=2cm, itemsep=18pt}
\tikzset{
  box/.style={draw, rounded corners=2pt, align=center, minimum height=0.8cm, inner sep=4pt, font=\small},
  decision/.style={draw, diamond, aspect=2.4, align=center, inner sep=1pt, font=\small},
  arrow/.style={-{Stealth[length=2mm]}},
}
\pgfplotstableread[col sep=comma]{../../docs/bench/snapshot.csv}\snapshot
\pgfplotstableread[col sep=comma]{../../docs/bench/overhead.csv}\overhead
\pgfplotstableread[col sep=comma]{../../docs/bench/optimization.csv}\opt
\begin{document}
""" + "\n".join(pages) + "\n\\end{document}\n"
(root / "video/slides/slides.tex").write_text(doc)

# Standalone figure files: same preamble, report text width, cropped tight.
preamble = doc.split("\\begin{document}")[0]
preamble = preamble.replace("\\documentclass{article}", "\\documentclass[border=8pt]{standalone}")
preamble = re.sub(r"\\usepackage\[paperwidth[^\n]*\n", "", preamble)
preamble += "\\setlength{\\textwidth}{16.4cm}\\setlength{\\linewidth}{16.4cm}\n"
for name, body in standalone.items():
    tex = root / f"video/slides/{name}.tex"
    tex.write_text(preamble + "\\begin{document}\n" + body + "\n\\end{document}\n")
    subprocess.run(["tectonic", "-X", "compile", tex.name], cwd=tex.parent, check=True, capture_output=True)
(root / "video/slides/order.txt").write_text("\n".join(order) + "\n")
print(len(order), "slides")
