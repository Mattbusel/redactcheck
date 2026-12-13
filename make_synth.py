"""Synthetic redaction failure modes (labelled) for redactcheck's benchmark."""
import sys, os
from reportlab.pdfgen import canvas
from pypdf import PdfReader, PdfWriter
from pypdf.generic import DictionaryObject, NameObject, ArrayObject, FloatObject, TextStringObject
out = sys.argv[1]; os.makedirs(out, exist_ok=True)
SSN = "SSN 123-45-6789"
def base(path, draw):
    c = canvas.Canvas(path); c.setFont("Helvetica", 12)
    c.drawString(72, 720, "Claimant: Jane Q. Example, DOB 04/12/1980"); draw(c); c.save()
def text_then_box(c):
    c.drawString(72, 700, SSN); c.setFillGray(0); c.rect(70, 696, 120, 16, fill=1, stroke=0)
def box_then_black_text(c):
    c.setFillGray(0); c.rect(70, 696, 120, 16, fill=1, stroke=0); c.drawString(72, 700, SSN)
def white_box(c):
    c.drawString(72, 700, SSN); c.setFillGray(1); c.rect(70, 696, 120, 16, fill=1, stroke=0)
def ocr_under_box(c):
    t = c.beginText(72, 700); t.setTextRenderMode(3); t.textLine(SSN); c.drawText(t)
    c.setFillGray(0); c.rect(70, 696, 120, 16, fill=1, stroke=0)
def proper(c):
    c.setFillGray(0); c.rect(70, 696, 120, 16, fill=1, stroke=0)
def white_text_on_box(c):
    c.setFillGray(0); c.rect(70, 696, 120, 16, fill=1, stroke=0); c.setFillGray(1); c.drawString(72, 700, "REDACTED")
cases = {"bad_text_then_box": text_then_box, "bad_box_then_black_text": box_then_black_text,
         "bad_whiteout_box": white_box, "bad_ocr_layer_under_box": ocr_under_box,
         "ok_text_removed": proper, "ok_white_label_on_box": white_text_on_box}
for k, f in cases.items(): base(f"{out}/{k}.pdf", f)
# annotation cases
def annot(name, subtype, extra):
    base(f"{out}/_tmp.pdf", lambda c: c.drawString(72, 700, SSN))
    w = PdfWriter(clone_from=f"{out}/_tmp.pdf")
    a = DictionaryObject({NameObject("/Type"): NameObject("/Annot"), NameObject("/Subtype"): NameObject(subtype),
        NameObject("/Rect"): ArrayObject([FloatObject(70), FloatObject(696), FloatObject(190), FloatObject(712)])})
    a.update(extra); w.pages[0][NameObject("/Annots")] = ArrayObject([w._add_object(a)])
    w.write(f"{out}/{name}.pdf")
annot("bad_unapplied_redact_annot", "/Redact", {})
annot("bad_black_square_annot", "/Square", {NameObject("/IC"): ArrayObject([FloatObject(0), FloatObject(0), FloatObject(0)])})
annot("bad_black_highlight_annot", "/Highlight", {NameObject("/C"): ArrayObject([FloatObject(0), FloatObject(0), FloatObject(0)])})
os.remove(f"{out}/_tmp.pdf")
# incremental update: original text, then appended revision whose page draws a box (text remains in revision 1)
base(f"{out}/_r1.pdf", lambda c: c.drawString(72, 700, SSN))
w = PdfWriter(f"{out}/_r1.pdf", incremental=True)
from pypdf.generic import ContentStream
w.add_metadata({"/Author": "Paralegal 7", "/Title": "Example v. Example"})
w.write(f"{out}/bad_metadata_and_revision.pdf"); os.remove(f"{out}/_r1.pdf")
