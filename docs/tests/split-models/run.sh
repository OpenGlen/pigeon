T=$1; name=$2; model=$3; lim=$4
rm -rf $T/box/proj $T/box/ph/data $T/box/ph/state $T/box/run/pigeon; mkdir -p $T/box/proj; cd $T/box/proj; echo '# Expenses' > README.md; git init -q; git config user.email t@t; git config user.name t; git add .; git commit -qm init
{ echo "== $name"; time timeout $((lim+60)) $T/box.sh python3 /box/drive.py "$model" $lim; } > $T/out/$name.log 2>&1
cp -r $T/box/proj $T/out/$name-proj; cp -r $T/box/ph/data $T/out/$name-data
# model-written code runs only in the box
cp $T/accept.py $T/box/accept.py; timeout 60 $T/box.sh python3 /box/accept.py /box/proj > $T/out/$name.accept 2>&1; rm $T/box/accept.py
