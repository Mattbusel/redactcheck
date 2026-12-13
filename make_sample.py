"""Fictional one-page filing with classic bad redactions (black boxes drawn over live text)."""
import sys
from reportlab.pdfgen import canvas
from reportlab.pdfbase.pdfmetrics import stringWidth
out = sys.argv[1]
c = canvas.Canvas(out); c.setTitle("Sample filing (fictional)"); c.setAuthor("Sample Clerk")
c.setFont("Times-Bold", 13); c.drawCentredString(306, 740, "IN THE DISTRICT COURT OF SAMPLE COUNTY")
c.setFont("Times-Roman", 12); c.drawCentredString(306, 722, "SAMPLE v. EXAMPLE, No. 00-CV-0000 (fictional document for demonstration)")
lines = ["DECLARATION OF A. SAMPLE", "", "1. My name is Alex Sample. I am over eighteen and competent to testify.",
         "2. My Social Security number is 123-45-6789 and my date of birth is 04/12/1980.",
         "3. I can be reached at (555) 010-4477 or alex.sample@example.com.",
         "4. The account at issue ends in 4417 and was opened in 2019."]
secrets = ["123-45-6789", "04/12/1980", "(555) 010-4477", "alex.sample@example.com"]
y = 680; boxes = []
for line in lines:
    c.drawString(72, y, line)
    for s in secrets:
        i = line.find(s)
        if i >= 0:
            x = 72 + stringWidth(line[:i], "Times-Roman", 12); boxes.append((x - 1, y - 3.5, stringWidth(s, "Times-Roman", 12) + 2, 14))
    y -= 20
c.setFillGray(0)
for x, yy, w, h in boxes: c.rect(x, yy, w, h, fill=1, stroke=0)
c.save()
